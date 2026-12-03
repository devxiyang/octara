//! Shares glyph shaping and exact-width line layouts across text documents and workers.

mod segments;
mod worker;

use segments::SegmentWidths;
use worker::{CachedShape, ShapeCache};
pub(super) use worker::{ShapeInput, ShapeWorker, Shaper};

use super::{
    TextWork,
    balanced::{Quality, Scratch},
    font_registry::FontRegistry,
    inline,
};
use octara_core::model::geometry::Size;
use octara_core::model::memory::{CacheBudget, CachePriority, CacheTrim, ManagedCache, MemoryPressure};
use octara_core::model::style::Direction;
use octara_core::model::text::{InlineAttachment, TextAlign, TextStyle, Wrap};
use parley::{Alignment, AlignmentOptions, BaseDirection, FontContext, FontWeight, Layout, LayoutContext, StyleProperty};
use rustc_hash::{FxHashMap, FxHasher};
use smallvec::SmallVec;
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};

const CACHE_BUDGET: usize = 32 << 20;
const PRESSURE_BUDGET: CacheBudget = CacheBudget::reclaimable(CACHE_BUDGET);
const ARC_HEADER: usize = 2 * size_of::<usize>();
const TABULAR_NUMS: [parley::FontFeature; 1] = [parley::FontFeature::new(parley::setting::Tag::from_bytes(*b"tnum"), 1)];

#[derive(Clone, Copy)]
pub(super) struct ShapeStyle {
    pub(super) direction: Direction,
    pub(super) text_scale: f32,
    pub(super) family: &'static str,
    pub(super) font_size: f32,
    pub(super) line_height: Option<f32>,
    pub(super) weight: u16,
    pub(super) italic: bool,
    pub(super) underline: bool,
    pub(super) strike: bool,
    pub(super) letter_spacing: f32,
    pub(super) tabular_nums: bool,
}

impl ShapeStyle {
    fn key(self) -> impl Eq + Hash {
        (
            self.family,
            self.font_size.to_bits(),
            self.line_height.map(f32::to_bits),
            self.weight,
            self.italic,
            self.underline,
            self.strike,
            self.letter_spacing.to_bits(),
            self.tabular_nums,
            self.direction,
            self.text_scale.to_bits(),
        )
    }
}

impl From<TextStyle> for ShapeStyle {
    fn from(style: TextStyle) -> Self {
        Self {
            direction: style.direction,
            text_scale: style.text_scale,
            family: style.family,
            font_size: style.font_size,
            line_height: Some(style.line_height),
            weight: style.weight,
            italic: style.italic,
            underline: style.underline,
            strike: style.strike,
            letter_spacing: style.letter_spacing,
            tabular_nums: style.tabular_nums,
        }
    }
}

#[derive(Clone)]
pub(super) struct Span {
    pub(super) range: Range<usize>,
    pub(super) brush: u16,
    pub(super) family: Option<&'static str>,
    pub(super) size: Option<f32>,
    pub(super) weight: Option<u16>,
    pub(super) italic: bool,
    pub(super) underline: bool,
    pub(super) strike: bool,
    pub(super) inset: f32,
}

impl Span {
    fn key(&self) -> impl Eq + Hash + use<> {
        (
            (self.range.start, self.range.end),
            self.brush,
            self.family,
            self.size.map(f32::to_bits),
            self.weight,
            self.italic,
            self.underline,
            self.strike,
            self.inset.to_bits(),
        )
    }
}

/// Glyph runs for a paragraph before line breaking. Documents can share this even when they wrap
/// at different widths. The cache only locks while looking up or publishing finished layouts.
pub(super) struct Shape {
    pub(super) layout: Layout<u16>,
    pub(super) inline: Vec<inline::Box>,
    segment_text: Option<Arc<str>>,
    segments: OnceLock<Option<SegmentWidths>>,
    shaping_bytes: usize,
    widths: Mutex<WidthCache>,
    cache: Option<(Weak<ShapeCache>, u64)>,
}

type LineKey = (Option<u32>, bool, Option<Quality>);

#[derive(Clone, Copy)]
pub(super) struct LineRequest {
    pub(super) width: Option<f32>,
    pub(super) justify: bool,
    pub(super) quality: Option<Quality>,
}

impl LineRequest {
    pub(super) fn new(style: TextStyle, width: Option<f32>) -> Self {
        let width = width.filter(|_| style.wrap.allows_soft_wrap());
        let justify = width.is_some() && style.align == TextAlign::Justify;
        let quality = width.and(match style.wrap {
            Wrap::Balance => Some(Quality::Balance),
            Wrap::Pretty => Some(Quality::Pretty),
            _ => None,
        });
        Self { width, justify, quality }
    }

    fn key(self) -> LineKey {
        (self.width.map(f32::to_bits), self.justify, self.quality)
    }
}

#[derive(Default)]
struct WidthCache {
    natural: Option<Arc<ShapedParagraph>>,
    bounded: SmallVec<[(LineKey, Arc<ShapedParagraph>); 4]>,
}

impl WidthCache {
    fn get(&mut self, key: LineKey) -> Option<Arc<ShapedParagraph>> {
        if key == (None, false, None) {
            return self.natural.clone();
        }
        let index = self.bounded.iter().position(|(entry, _)| *entry == key)?;
        self.bounded[index..].rotate_left(1);
        self.bounded.last().map(|(_, paragraph)| paragraph.clone())
    }

    fn insert(&mut self, key: LineKey, paragraph: Arc<ShapedParagraph>) -> Option<Arc<ShapedParagraph>> {
        if key == (None, false, None) {
            return self.natural.replace(paragraph);
        }
        let retired = (self.bounded.len() == self.bounded.inline_size()).then(|| self.bounded.remove(0).1);
        self.bounded.push((key, paragraph));
        retired
    }
}

pub(super) struct ShapedParagraph {
    pub(super) layout: Layout<u16>,
    measured: Size,
    bytes: usize,
}

impl Shape {
    fn base_bytes(&self) -> usize {
        #[cfg(any(feature = "paint", test))]
        let label_bytes: usize = self
            .inline
            .iter()
            .filter_map(|item| match &item.content {
                // The enclosing shape can keep a label layout alive after its own entry is evicted.
                inline::Content::Pill { label: Some(label), .. } => Some(label.shape.bytes),
                _ => None,
            })
            .sum();
        #[cfg(not(any(feature = "paint", test)))]
        let label_bytes = 0;
        size_of::<Self>()
            + ARC_HEADER
            + self.shaping_bytes
            + line_bytes(self.layout.len(), self.layout.lines().map(|line| line.len()).sum())
            + self.inline.capacity() * size_of::<inline::Box>()
            + label_bytes
    }

    pub(super) fn at(&self, width: Option<f32>, justify: bool, work: &mut TextWork) -> Arc<ShapedParagraph> {
        self.at_width(LineRequest { width, justify, quality: None }, None, work).0
    }

    pub(super) fn at_wrapped(&self, request: LineRequest, scratch: &mut Scratch, work: &mut TextWork) -> Arc<ShapedParagraph> {
        self.at_width(request, Some(scratch), work).0
    }

    #[cfg(test)]
    pub(super) fn measure(&self, width: Option<f32>, max_lines: usize, justify: bool, work: &mut TextWork) -> (Size, usize) {
        self.measure_request(LineRequest { width, justify, quality: None }, max_lines, None, work)
    }

    pub(super) fn measure_wrapped(
        &self,
        request: LineRequest,
        max_lines: usize,
        scratch: &mut Scratch,
        work: &mut TextWork,
    ) -> (Size, usize) {
        self.measure_request(request, max_lines, Some(scratch), work)
    }

    fn measure_request(
        &self,
        request: LineRequest,
        max_lines: usize,
        mut scratch: Option<&mut Scratch>,
        work: &mut TextWork,
    ) -> (Size, usize) {
        let mut cached = None;
        let segments = if let Some(segments) = self.segments.get() {
            segments.as_ref()
        } else if self.segment_text.is_some() {
            // A pre-shaper or presentation may already have built this exact width.
            cached = self.widths.lock().expect("paragraph widths").get(request.key());
            if cached.is_some() { None } else { self.segment_widths(work) }
        } else {
            None
        };
        if let Some(measured) = segments.and_then(|segments| {
            if let (Some(quality), Some(width), Some(scratch)) = (request.quality, request.width, scratch.as_deref_mut()) {
                segments.measure_balanced(width, max_lines, quality, scratch)
            } else {
                segments.measure(request.width, max_lines)
            }
        }) {
            work.measure_probe_hits += 1;
            return measured;
        }
        let (paragraph, hit) = cached.map_or_else(|| self.at_width(request, scratch, work), |paragraph| (paragraph, true));
        work.measure_probe_hits += u64::from(hit);
        if paragraph.layout.len() <= max_lines {
            return (paragraph.measured, paragraph.layout.len());
        }
        (measure_lines(&paragraph.layout, max_lines).0, max_lines)
    }

    fn segment_widths(&self, work: &mut TextWork) -> Option<&SegmentWidths> {
        let text = self.segment_text.as_ref()?;
        self.segments
            .get_or_init(|| {
                let segments = SegmentWidths::extract(&self.layout, text, work)?;
                self.account_cache_bytes(segments.bytes(), 0);
                Some(segments)
            })
            .as_ref()
    }

    fn at_width(&self, request: LineRequest, scratch: Option<&mut Scratch>, work: &mut TextWork) -> (Arc<ShapedParagraph>, bool) {
        let key = request.key();
        if let Some(hit) = self.widths.lock().expect("paragraph widths").get(key) {
            return (hit, true);
        }
        let mut layout = self.layout.clone();
        let alignment = if request.justify { Alignment::Justify } else { Alignment::Left };
        layout.set_alignment(alignment, AlignmentOptions::default());
        let balanced = match (request.quality, request.width, scratch) {
            (Some(quality), Some(width), Some(scratch)) => {
                self.segment_widths(work).is_some_and(|segments| segments.break_layout(&mut layout, width, quality, scratch))
            }
            _ => false,
        };
        if !balanced {
            layout.break_all_lines(request.width);
        }
        work.line_breaks += 1;
        let (measured, items) = measure_lines(&layout, usize::MAX);
        let bytes = size_of::<ShapedParagraph>() + ARC_HEADER + self.shaping_bytes + line_bytes(layout.len(), items);
        let paragraph = Arc::new(ShapedParagraph { layout, measured, bytes });
        let mut widths = self.widths.lock().expect("paragraph widths");
        if let Some(hit) = widths.get(key) {
            return (hit, false);
        }
        // Publish and account under the width lock. The cache never acquires a width lock.
        let retired = widths.insert(key, paragraph.clone());
        let evicted = self.account_cache_bytes(bytes, retired.as_ref().map_or(0, |retired| retired.bytes));
        drop(widths);
        drop(retired);
        drop(evicted);
        (paragraph, false)
    }

    fn account_cache_bytes(&self, added: usize, removed: usize) -> Vec<CachedShape> {
        let Some((cache, hash)) = &self.cache else { return Vec::new() };
        let Some(cache) = cache.upgrade() else { return Vec::new() };
        cache.entries.lock().expect("shape cache").resize(*hash, self, added, removed)
    }
}

pub(super) fn line_width(metrics: &parley::LineMetrics) -> f32 {
    (metrics.advance - metrics.hanging_advance).max(0.0)
}

fn measure_lines(layout: &Layout<u16>, max_lines: usize) -> (Size, usize) {
    let mut size = Size::<f32>::default();
    let mut items = 0;
    for line in layout.lines().take(max_lines) {
        let metrics = line.metrics();
        size.width = size.width.max(line_width(metrics));
        size.height += metrics.line_height;
        items += line.len();
    }
    (size, items)
}

fn shaping_bytes(layout: &Layout<u16>) -> usize {
    // Parley keeps its buffer capacities private. Estimate shaping storage from projected text,
    // resolved styles, and inline boxes. Cloning a layout also copies these buffers.
    512 + 64 * layout.text_len()
        + (size_of::<parley::Style<u16>>() + 32) * 2 * layout.styles().len()
        + (size_of::<parley::InlineBox>() + 16) * 2 * layout.inline_boxes().len()
}

fn line_bytes(lines: usize, items: usize) -> usize {
    // Line records include metrics, and each has a range of line items. Round up for Vec growth.
    let capacity = |count: usize| if count == 0 { 0 } else { count.next_power_of_two().max(4) };
    capacity(lines) * (size_of::<parley::LineMetrics>() + 64) + capacity(items) * 48
}

#[cfg(test)]
#[path = "segment_widths_tests.rs"]
mod segment_widths_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_width_working_set_stays_warm_until_more_widths_fill_the_cache() {
        let worker = ShapeWorker::new(Arc::new(FontRegistry::new(false)));
        let style = ShapeStyle { family: "ui-monospace", ..TextStyle::default().into() };
        let lines: Vec<_> = (0..1_600)
            .map(|index| format!("let checkpoint_{index:04} = queue.submit({index:04} + 7 * 100)?; // Record a checkpoint"))
            .collect();

        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let mut shaper = worker.shaper();
                    let mut work = TextWork::default();
                    for line in &lines {
                        shaper.plain(line, style, &mut work).at(None, false, &mut work);
                    }
                    assert_eq!(work.shapes_built, lines.len() as u64);
                    assert_eq!(work.line_breaks, lines.len() as u64);
                })
                .join()
                .unwrap();
        });

        let mut shaper = worker.shaper();
        let mut work = TextWork::default();
        for line in lines.iter().rev() {
            shaper.plain(line, style, &mut work).at(None, false, &mut work);
        }
        assert_eq!(work.shape_cache_hits, lines.len() as u64);
        assert_eq!(work.shapes_built, 0);
        assert_eq!(work.line_breaks, 0);

        let evicted = shaper.plain(&lines[0], style, &mut work);
        for line in &lines {
            let shape = shaper.plain(line, style, &mut work);
            for width in [1_000.0, 1_100.0, 1_200.0, 1_300.0] {
                shape.at(Some(width), false, &mut work);
            }
        }
        let mut work = TextWork::default();
        let newest = shaper.plain(lines.last().unwrap(), style, &mut work);
        newest.at(Some(1_300.0), false, &mut work);
        assert_eq!(work.shape_cache_hits, 1);
        assert_eq!(work.line_breaks, 0);

        let retained_bytes = shaper.retained_bytes();
        assert!(retained_bytes <= CACHE_BUDGET);
        newest.at(Some(1_400.0), false, &mut work);
        assert_eq!(shaper.retained_bytes(), retained_bytes);

        let replacement = shaper.plain(&lines[0], style, &mut work);
        assert_eq!(work.shapes_built, 1);
        assert!(!Arc::ptr_eq(&evicted, &replacement));

        let retained_bytes = shaper.retained_bytes();
        let narrow = evicted.at(Some(0.0), false, &mut work);
        assert!(narrow.layout.len() > 1);
        assert_eq!(shaper.retained_bytes(), retained_bytes);
    }
}
