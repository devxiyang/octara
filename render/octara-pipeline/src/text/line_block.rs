//! Width-specific metrics over persistent, compact logical line blocks.

use super::{Document, Presentation, TextEngine, ascii::AsciiFastScanner, document::Paragraph, shape_cache::LineRequest};
use octara_core::model::{
    geometry::Size,
    text::{TextLine, TextStyle},
};
use octara_core::tree::editor::EditorRope;
use std::{
    ops::Range,
    sync::{Arc, Mutex, OnceLock},
};

pub(super) const BLOCK_LINES: usize = 64;

enum LineEnds {
    Compact(Box<[u16]>),
    Wide(Box<[usize]>),
}

impl LineEnds {
    fn len(&self) -> usize {
        match self {
            Self::Compact(ends) => ends.len(),
            Self::Wide(ends) => ends.len(),
        }
    }

    fn at(&self, index: usize) -> usize {
        match self {
            Self::Compact(ends) => usize::from(ends[index]),
            Self::Wide(ends) => ends[index],
        }
    }
}

struct LineBlock {
    text: Box<str>,
    ends: LineEnds,
    ascii: u64,
    metrics: Mutex<WidthMetrics<BlockMetrics>>,
}

struct WidthMetrics<T> {
    natural: Option<Arc<T>>,
    bounded: Option<(u32, Arc<T>)>,
}

impl<T> Default for WidthMetrics<T> {
    fn default() -> Self {
        Self { natural: None, bounded: None }
    }
}

impl<T> WidthMetrics<T> {
    fn get(&self, width: Option<u32>) -> Option<Arc<T>> {
        match width {
            None => self.natural.clone(),
            Some(width) => self.bounded.as_ref().filter(|(at, _)| *at == width).map(|(_, metrics)| metrics.clone()),
        }
    }

    fn set(&mut self, width: Option<u32>, metrics: Arc<T>) {
        match width {
            None => self.natural = Some(metrics),
            Some(width) => self.bounded = Some((width, metrics)),
        }
    }
}

impl LineBlock {
    fn split(text: &str, terminal: bool) -> impl Iterator<Item = Arc<Self>> {
        let mut ends = text.match_indices('\n').map(|(at, _)| at + 1).chain(terminal.then_some(text.len()));
        let mut start = 0;
        std::iter::from_fn(move || {
            let local: smallvec::SmallVec<[usize; BLOCK_LINES]> = ends.by_ref().take(BLOCK_LINES).map(|end| end - start).collect();
            let len = *local.last()?;
            let text = &text[start..start + len];
            let mut previous = 0;
            let mut ascii = 0;
            for (index, &end) in local.iter().enumerate() {
                if AsciiFastScanner::accepts(without_delimiter(&text[previous..end])) {
                    ascii |= 1 << index;
                }
                previous = end;
            }
            let ends = if u16::try_from(len).is_ok() {
                LineEnds::Compact(local.iter().map(|&end| end as u16).collect())
            } else {
                LineEnds::Wide(local.into_boxed_slice())
            };
            start += len;
            Some(Arc::new(Self { text: text.into(), ends, ascii, metrics: Mutex::default() }))
        })
    }

    fn line(&self, index: usize) -> (&str, Range<usize>) {
        let start = if index == 0 { 0 } else { self.ends.at(index - 1) };
        let next = self.ends.at(index);
        (without_delimiter(&self.text[start..next]), start..next)
    }

    fn is_ascii(&self, index: usize) -> bool {
        self.ascii & (1 << index) != 0
    }

    fn line_at(&self, byte: usize) -> usize {
        // The bounded block avoids an index per source byte. At a line break,
        // the first byte after the delimiter belongs to the following line.
        (0..self.ends.len().saturating_sub(1)).find(|&index| self.ends.at(index) > byte).unwrap_or(self.ends.len() - 1)
    }

    fn measure(
        &self,
        engine: &mut TextEngine,
        scanner: Option<&AsciiFastScanner>,
        style: TextStyle,
        width: Option<f32>,
    ) -> Arc<BlockMetrics> {
        let key = width.map(f32::to_bits);
        if let Some(metrics) = self.metrics.lock().expect("line block metrics").get(key) {
            return metrics;
        }
        let request = LineRequest::new(style, width);
        let mut size = Size::<f32>::default();
        let mut count = 0;
        let mut integral_heights = true;
        let lines = (0..self.ends.len())
            .map(|index| {
                let (text, _) = self.line(index);
                let (measured, lines) = if let Some(scanner) = scanner.filter(|_| request.quality.is_none() && self.is_ascii(index)) {
                    let mut line_width = 0.0_f32;
                    let mut lines = 0;
                    let mut height = 0.0;
                    scanner.scan(text, width, |_, width| {
                        line_width = line_width.max(width);
                        height += scanner.line_height();
                        lines += 1;
                    });
                    (Size::new(line_width, height), lines)
                } else {
                    let shape = engine.shaper.plain(text, style.into(), &mut engine.work);
                    shape.measure_wrapped(request, usize::MAX, &mut engine.shaper.wrap_scratch, &mut engine.work)
                };
                let line = LineMetrics { top: size.height, height: measured.height, first_visual: count };
                integral_heights &= measured.height.fract() == 0.0;
                size.height += measured.height;
                size.width = size.width.max(measured.width);
                count += lines;
                line
            })
            .collect();
        let metrics = Arc::new(BlockMetrics { lines, size, count, integral_heights });
        self.metrics.lock().expect("line block metrics").set(key, metrics.clone());
        metrics
    }
}

fn without_delimiter(text: &str) -> &str {
    if let Some(without_lf) = text.strip_suffix('\n') { without_lf.strip_suffix('\r').unwrap_or(without_lf) } else { text }
}

struct Block {
    first: usize,
    byte: usize,
    data: Arc<LineBlock>,
}

#[derive(Clone, Copy)]
struct LineMetrics {
    top: f32,
    height: f32,
    first_visual: usize,
}

struct BlockMetrics {
    lines: Box<[LineMetrics]>,
    size: Size,
    count: usize,
    integral_heights: bool,
}

struct MeasuredBlock {
    top: f32,
    first_visual: usize,
    metrics: Arc<BlockMetrics>,
    precise_tops: Option<Box<[f32]>>,
}

impl MeasuredBlock {
    fn line_top(&self, line: usize) -> f32 {
        self.precise_tops.as_ref().map_or_else(|| self.top + self.metrics.lines[line].top, |tops| tops[line])
    }
}

pub(super) struct LineLayout {
    pub(super) size: Size,
    pub(super) count: usize,
    blocks: Box<[MeasuredBlock]>,
}

pub(super) struct LineDocument {
    blocks: Box<[Block]>,
    count: usize,
    rope: Option<EditorRope>,
    scanner: Arc<OnceLock<Option<AsciiFastScanner>>>,
    measured: Mutex<WidthMetrics<LineLayout>>,
}

impl LineDocument {
    fn new(
        blocks: impl IntoIterator<Item = Arc<LineBlock>>,
        rope: Option<EditorRope>,
        scanner: Arc<OnceLock<Option<AsciiFastScanner>>>,
    ) -> Self {
        let mut first = 0;
        let mut byte = 0;
        let blocks = blocks
            .into_iter()
            .map(|data| {
                let record = Block { first, byte, data };
                first += record.data.ends.len();
                byte += record.data.text.len();
                record
            })
            .collect();
        Self { blocks, count: first, rope, scanner, measured: Mutex::default() }
    }

    pub(super) fn from_text(value: &str) -> Self {
        Self::new(LineBlock::split(value, true), None, Arc::default())
    }

    pub(super) fn from_editor(rope: &EditorRope, previous: Option<&Self>) -> Self {
        if let Some(previous) = previous
            && let Some((removed, inserted)) = previous.rope.as_ref().and_then(|old| rope.splice_since(old))
        {
            let start = previous.block_at_byte(removed.start);
            let mut end = previous.block_at_byte(removed.end) + 1;
            if previous.rope.as_ref().is_some_and(|old| old.line_breaks() != rope.line_breaks())
                && previous.blocks.get(end).is_some_and(|block| block.data.ends.len() < BLOCK_LINES)
            {
                end += 1;
            }
            let upper = previous.blocks.get(end).map_or(rope.len(), |after| after.byte - removed.len() + inserted);
            let changed = rope.slice(previous.blocks[start].byte..upper).expect("editor splice with valid block boundaries");
            let blocks = previous.blocks[..start]
                .iter()
                .map(|block| block.data.clone())
                .chain(LineBlock::split(&changed, end == previous.blocks.len()))
                .chain(previous.blocks[end..].iter().map(|block| block.data.clone()));
            return Self::new(blocks, Some(rope.clone()), previous.scanner.clone());
        }
        let blocks = (0..=rope.line_breaks() / BLOCK_LINES).flat_map(|block| {
            let start = rope.line_start(block * BLOCK_LINES).expect("logical block start");
            let next = rope.line_start((block + 1) * BLOCK_LINES);
            let text = rope.slice(start..next.unwrap_or_else(|| rope.len())).expect("logical block range");
            LineBlock::split(&text, next.is_none()).collect::<smallvec::SmallVec<[_; 1]>>()
        });
        Self::new(blocks, Some(rope.clone()), Arc::default())
    }

    fn block_at_byte(&self, byte: usize) -> usize {
        self.blocks.partition_point(|block| block.byte <= byte).saturating_sub(1)
    }

    pub(super) fn logical_at_byte(&self, byte: usize) -> usize {
        let block = &self.blocks[self.block_at_byte(byte)];
        block.first + block.data.line_at(byte - block.byte)
    }

    pub(super) fn logical_at_visual(&self, layout: &LineLayout, visual: usize) -> usize {
        let index = layout.blocks.partition_point(|block| block.first_visual <= visual).saturating_sub(1);
        let block = &layout.blocks[index];
        let inside = visual - block.first_visual;
        self.blocks[index].first + block.metrics.lines.partition_point(|line| line.first_visual <= inside).saturating_sub(1)
    }

    pub(super) fn first_visual(&self, layout: &LineLayout, logical: usize) -> usize {
        let index = self.blocks.partition_point(|block| block.first <= logical).saturating_sub(1);
        let block = &layout.blocks[index];
        block.first_visual + block.metrics.lines[logical - self.blocks[index].first].first_visual
    }

    pub(super) fn visible(&self, layout: &LineLayout, top: f32, bottom: f32) -> Range<usize> {
        if top >= bottom || bottom < 0.0 || top > layout.size.height {
            return 0..0;
        }
        let start = self.logical_at_y(layout, top);
        let end = self.logical_at_y(layout, bottom);
        start..(end + 1).min(self.count)
    }

    pub(super) fn logical_at_y(&self, layout: &LineLayout, y: f32) -> usize {
        let index = layout.blocks.partition_point(|block| block.top <= y).saturating_sub(1);
        let measured = &layout.blocks[index];
        let after = if let Some(tops) = &measured.precise_tops {
            tops.partition_point(|&top| top <= y)
        } else {
            measured.metrics.lines.partition_point(|line| measured.top + line.top <= y)
        };
        self.blocks[index].first + after.saturating_sub(1)
    }

    pub(super) fn near(&self, logical: usize) -> Range<usize> {
        logical.saturating_sub(1)..(logical + 2).min(self.count)
    }

    pub(super) fn layout(&self, engine: &mut TextEngine, style: TextStyle, width: Option<f32>) -> Arc<LineLayout> {
        let breaks = width.filter(|_| style.wrap.allows_soft_wrap());
        let key = breaks.map(f32::to_bits);
        if let Some(layout) = self.measured.lock().expect("document line metrics").get(key) {
            return layout;
        }
        let scanner = (LineRequest::new(style, width).quality.is_none())
            .then(|| self.scanner.get_or_init(|| AsciiFastScanner::new(engine, style)).as_ref())
            .flatten();
        let mut size = Size::<f32>::default();
        let mut count = 0;
        let blocks = self
            .blocks
            .iter()
            .map(|block| {
                let metrics = block.data.measure(engine, scanner, style, breaks);
                let top = size.height;
                let grouped = top + metrics.size.height;
                // Integer pixel heights add exactly within the f32 mantissa. Otherwise retain
                // the original paragraph summation order, including at block boundaries.
                let precise_tops = if top.fract() == 0.0 && metrics.integral_heights && grouped <= 16_777_216.0 {
                    size.height = grouped;
                    None
                } else {
                    Some(
                        metrics
                            .lines
                            .iter()
                            .map(|line| {
                                let top = size.height;
                                size.height += line.height;
                                top
                            })
                            .collect(),
                    )
                };
                let measured = MeasuredBlock { top, first_visual: count, metrics, precise_tops };
                size.width = size.width.max(measured.metrics.size.width);
                count += measured.metrics.count;
                measured
            })
            .collect();
        let layout = Arc::new(LineLayout { size, count, blocks });
        self.measured.lock().expect("document line metrics").set(key, layout.clone());
        layout
    }

    pub(super) fn text_len(&self) -> usize {
        self.blocks.last().map_or(0, |block| block.byte + block.data.text.len())
    }

    pub(super) fn all_lines(&self) -> Range<usize> {
        0..self.count
    }

    pub(super) fn present(
        &self,
        engine: &mut TextEngine,
        style: TextStyle,
        width: f32,
        layout: &LineLayout,
        range: Range<usize>,
    ) -> Presentation {
        let mut out = Presentation { size: layout.size, ..Presentation::default() };
        let mut lines = Vec::<TextLine>::new();
        let start = self.blocks.partition_point(|block| block.first <= range.start).saturating_sub(1);
        let scanner = self.scanner.get().and_then(Option::as_ref).filter(|_| LineRequest::new(style, Some(width)).quality.is_none());
        for (block, measured) in self.blocks[start..].iter().zip(&layout.blocks[start..]).take_while(|(block, _)| block.first < range.end) {
            let local = range.start.saturating_sub(block.first)..(range.end - block.first).min(block.data.ends.len());
            for index in local {
                let y = measured.line_top(index);
                let (value, source) = block.data.line(index);
                let source = block.byte + source.start..block.byte + source.end;
                if let Some(scanner) = scanner.filter(|_| block.data.is_ascii(index)) {
                    scanner.push_lines(value, source, width, y, &mut lines, &mut out);
                } else {
                    let shape = engine.shaper.plain(value, style.into(), &mut engine.work);
                    let paragraph =
                        Paragraph { start: source.start, end: source.start + value.len(), next: source.end, shape, first_attachment: 0 };
                    let document = Document::new(vec![paragraph], style, Vec::new(), false);
                    let mut line = engine.present(&document, Some(width));
                    for visual in Arc::make_mut(&mut line.lines) {
                        visual.rect.y += y;
                        visual.glyph_top += y;
                        for fragment in Arc::make_mut(&mut visual.fragments) {
                            fragment.rect.y += y;
                        }
                    }
                    lines.extend(line.lines.iter().cloned());
                    out.glyphs.extend(line.glyphs.drain(..).map(|mut run| {
                        run.offset.y += y;
                        run
                    }));
                    out.decorations.extend(line.decorations.drain(..).map(|mut decoration| {
                        decoration.rect.y += y;
                        decoration
                    }));
                }
            }
        }
        out.glyph_count = out.glyphs.iter().map(|run| run.glyphs.len()).sum();
        out.lines = lines.into();
        out
    }
}

#[cfg(test)]
mod tests;
