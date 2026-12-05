use crate::ast::{Block, Inline, Kind, Style};
use crate::pills::{RecognizedLink, TextRecognizer};
use crate::slots::{BlockPlacement, CodeInfo, SlotContent, SlotId, SlotRecord};
use std::{cmp::Reverse, collections::HashMap, ops::Range, sync::Arc};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CollectedBlocks {
    pub images: Arc<[ImageOccurrence]>,
    pub links: Arc<[LinkOccurrence]>,
    pub slots: Arc<[SlotRecord]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageOccurrence {
    pub id: SlotId,
    pub url: Arc<str>,
    pub alt: Arc<str>,
    pub title: Option<Arc<str>>,
    pub occurrence_index: usize,
    pub placement: BlockPlacement,
    pub block: Range<usize>,
    /// Position of an inline occurrence in its block, in cell order for tables.
    pub inline: Option<(usize, Range<usize>)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkOccurrence {
    pub url: Arc<str>,
    pub label: Arc<str>,
    pub block: Range<usize>,
    pub recognized: bool,
}

struct OverlayData {
    blocks: Arc<[Arc<BlockEntries>]>,
    recognizer: TextRecognizer,
    finished_end: usize,
}

/// Side data for immutable Markdown blocks. Keeping an overlay also keeps the
/// matching image/slot occurrence numbering for its particular document version.
#[derive(Clone)]
pub struct AstOverlay(Arc<OverlayData>);

impl PartialEq for AstOverlay {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl AstOverlay {
    pub(crate) fn for_document(blocks: &[Arc<Block>], source: &str, finished_end: usize, recognizer: Option<&TextRecognizer>) -> Self {
        let mut overlay = OverlayBuilder { recognizer: recognizer.cloned().unwrap_or_default(), ..OverlayBuilder::default() };
        #[cfg(not(feature = "math"))]
        let _ = source;
        overlay.extend(
            blocks,
            0,
            #[cfg(feature = "math")]
            source,
        );
        Self(Arc::new(OverlayData { blocks: overlay.blocks.into(), recognizer: overlay.recognizer, finished_end }))
    }

    pub(crate) fn for_row(&self, index: usize) -> Self {
        Self(Arc::new(OverlayData {
            blocks: Arc::from([self.0.blocks[index].clone()]),
            recognizer: self.0.recognizer.clone(),
            finished_end: self.0.finished_end,
        }))
    }

    pub(crate) fn same_row(&self, block: &Block, other: &Self, other_block: &Block) -> bool {
        self.is_finished(block) == other.is_finished(other_block)
            && (Arc::ptr_eq(&self.0.blocks[0], &other.0.blocks[0]) || self.0.blocks[0] == other.0.blocks[0])
    }

    fn entries(&self, block: &Block) -> Option<&BlockEntries> {
        let i = self.0.blocks.partition_point(|entry| entry.source.start <= block.source.start);
        self.0.blocks.get(i.checked_sub(1)?).map(Arc::as_ref)
    }

    pub fn slot(&self, block: &Block) -> Option<&SlotRecord> {
        let entry = self.entries(block)?;
        entry.slot_index.get(&block.source).map(|&index| &entry.slots[index])
    }

    #[cfg(feature = "math")]
    pub(crate) fn math_source(&self, block: &Block) -> Option<&Arc<str>> {
        let sources = &self.entries(block)?.math_sources;
        let index = sources.binary_search_by_key(&block.source.start, |(start, _)| *start).ok()?;
        Some(&sources[index].1)
    }

    pub fn images_in<'a>(&'a self, block: &'a Block) -> impl Iterator<Item = &'a ImageOccurrence> {
        self.entries(block).into_iter().flat_map(|entry| entry.images.iter()).filter(move |image| image.block == block.source)
    }

    pub fn links(&self, inline: &Inline) -> Vec<RecognizedLink> {
        auto_links(&self.0.recognizer, inline)
    }

    /// Recognized links stored for an authored inline run in this document version.
    pub fn recognized_for(&self, block: &Block, run: usize) -> Arc<[RecognizedLink]> {
        self.entries(block).and_then(|entry| entry.recognized.get(&(block.source.clone(), run))).cloned().unwrap_or_default()
    }

    pub fn is_finished(&self, block: &Block) -> bool {
        block.source.end <= self.0.finished_end
    }
}

fn auto_links(recognizer: &TextRecognizer, inline: &Inline) -> Vec<RecognizedLink> {
    let mut links = recognizer.recognize(&inline.text);
    if links.is_empty() {
        return links;
    }
    let mut excluded = inline
        .styles
        .iter()
        .filter_map(|(range, style)| {
            (style.is_math() || matches!(style, Style::Link(_) | Style::Image { .. } | Style::Code | Style::Spoiler)).then_some(range)
        })
        .collect::<Vec<_>>();
    excluded.sort_unstable_by_key(|range| range.start);
    let mut ranges = excluded.into_iter().peekable();
    links.retain(|link| {
        while ranges.peek().is_some_and(|range| range.end <= link.range.start) {
            ranges.next();
        }
        ranges.peek().is_none_or(|range| range.start >= link.range.end)
    });
    links
}

#[derive(Default)]
pub(super) struct OverlayBuilder {
    pub(super) dirty_from: Option<usize>,
    recognizer: TextRecognizer,
    blocks: Vec<Arc<BlockEntries>>,
    counts: HashMap<Counter, usize>,
    images: usize,
}

#[derive(Default, PartialEq)]
struct BlockEntries {
    source: Range<usize>,
    slots: Vec<SlotRecord>,
    slot_index: HashMap<Range<usize>, usize>,
    #[cfg(feature = "math")]
    math_sources: Vec<(usize, Arc<str>)>,
    recognized: HashMap<(Range<usize>, usize), Arc<[RecognizedLink]>>,
    links: Vec<LinkOccurrence>,
    images: Vec<ImageOccurrence>,
    counters: Vec<Counter>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Counter {
    kind: &'static str,
    hash: u64,
}

impl OverlayBuilder {
    pub(super) fn with_recognizer(recognizer: TextRecognizer) -> Self {
        Self { recognizer, dirty_from: Some(0), ..Self::default() }
    }

    pub(super) fn overlay(&self, finished_end: usize) -> AstOverlay {
        AstOverlay(Arc::new(OverlayData { blocks: self.blocks.as_slice().into(), recognizer: self.recognizer.clone(), finished_end }))
    }

    pub(super) fn extend(&mut self, blocks: &[Arc<Block>], kept: usize, #[cfg(feature = "math")] source: &str) {
        for block in self.blocks.drain(kept..) {
            self.images -= block.images.len();
            for counter in &block.counters {
                let count = self.counts.get_mut(counter).expect("collected occurrence");
                *count -= 1;
                if *count == 0 {
                    self.counts.remove(counter);
                }
            }
        }
        for block in &blocks[kept..] {
            let mut out = BlockEntries { source: block.source.clone(), ..BlockEntries::default() };
            self.visit(
                &mut out,
                block,
                BlockPlacement::Root,
                #[cfg(feature = "math")]
                source,
            );
            self.blocks.push(Arc::new(out));
        }
    }

    pub(super) fn collected(&self) -> CollectedBlocks {
        CollectedBlocks {
            images: self.blocks.iter().flat_map(|block| block.images.iter().cloned()).collect(),
            links: self.blocks.iter().flat_map(|block| block.links.iter().cloned()).collect(),
            slots: self.blocks.iter().flat_map(|block| block.slots.iter().cloned()).collect(),
        }
    }

    fn visit(&mut self, out: &mut BlockEntries, block: &Block, placement: BlockPlacement, #[cfg(feature = "math")] source: &str) {
        let content = match &block.kind {
            Kind::Code { lang, info, text, is_complete } => SlotContent::Code {
                info: CodeInfo { lang: lang.as_str().into(), info: info.as_str().into() },
                code: text.as_str().into(),
                is_complete: *is_complete,
            },
            Kind::Math { tex, is_complete } => {
                #[cfg(feature = "math")]
                if let Some(raw) = source.get(block.source.clone()).map(str::trim_start)
                    && raw.starts_with("$$")
                {
                    let raw = if *is_complete { raw.trim_end() } else { raw };
                    out.math_sources.push((block.source.start, raw.into()));
                }
                SlotContent::Math { tex: tex.as_str().into(), is_complete: *is_complete }
            }
            Kind::Directive { name, attrs, body, is_complete } => SlotContent::Directive {
                name: name.as_str().into(),
                attrs: attrs.iter().map(|(key, value)| (key.as_str().into(), value.as_str().into())).collect(),
                body: body.as_str().into(),
                is_complete: *is_complete,
            },
            Kind::Video { src, poster } => SlotContent::Video { src: src.as_str().into(), poster: poster.as_deref().map(Arc::from) },
            Kind::Image { url, alt, title } => SlotContent::Image {
                url: url.as_str().into(),
                alt: alt.as_str().into(),
                title: title_value(title),
                occurrence_index: self.images,
            },
            Kind::Paragraph(inline) => {
                self.inline(out, block, placement, 0, inline);
                let Some(url) = standalone_link(inline) else { return };
                SlotContent::StandaloneLink { url: url.into(), label: inline.text.as_str().into() }
            }
            Kind::Heading(_, inline) | Kind::Spoiler(inline) => {
                self.inline(out, block, placement, 0, inline);
                return;
            }
            Kind::Table { head, rows, .. } => {
                let width = std::iter::once(head).chain(rows).map(Vec::len).max().unwrap_or_default();
                for (row, cells) in std::iter::once(head).chain(rows).enumerate() {
                    for (column, cell) in cells.iter().enumerate() {
                        self.inline(out, block, placement, row * width + column, cell);
                    }
                }
                return;
            }
            Kind::Quote { callout, blocks } => {
                let placement = callout.map_or(BlockPlacement::Blockquote, BlockPlacement::Callout);
                for child in blocks {
                    self.visit(
                        out,
                        child,
                        placement,
                        #[cfg(feature = "math")]
                        source,
                    );
                }
                return;
            }
            Kind::List { items, .. } => {
                for child in items.iter().flat_map(|item| &item.blocks) {
                    self.visit(
                        out,
                        child,
                        placement,
                        #[cfg(feature = "math")]
                        source,
                    );
                }
                return;
            }
            Kind::Rule => return,
        };
        let id = self.id(out, &content);
        if let SlotContent::Image { url, alt, title, occurrence_index } = &content {
            out.images.push(ImageOccurrence {
                id: id.clone(),
                url: url.clone(),
                alt: alt.clone(),
                title: title.clone(),
                occurrence_index: *occurrence_index,
                placement,
                block: block.source.clone(),
                inline: None,
            });
            self.images += 1;
        }
        out.slot_index.insert(block.source.clone(), out.slots.len());
        out.slots.push(SlotRecord { id, placement, content });
    }

    fn inline(&mut self, out: &mut BlockEntries, block: &Block, placement: BlockPlacement, run: usize, inline: &Inline) {
        let recognized = auto_links(&self.recognizer, inline);
        let mut links = recognized.iter().map(|link| (link.range.clone(), link.url.clone(), true)).collect::<Vec<_>>();
        if !recognized.is_empty() {
            out.recognized.insert((block.source.clone(), run), recognized.into());
        }
        for (range, style) in &inline.styles {
            if let Style::Link(url) = style {
                links.push((range.clone(), url.as_str().into(), false));
            }
        }
        links.sort_by_key(|(range, _, _)| range.start);
        for (range, url, recognized) in links {
            if let Some(label) = inline.text.get(range) {
                out.links.push(LinkOccurrence { url, label: label.into(), block: block.source.clone(), recognized });
            }
        }
        for (range, style) in inline_images(inline) {
            let Style::Image { url, title } = style else { continue };
            let url: Arc<str> = url.as_str().into();
            let alt: Arc<str> = inline.text.get(range.clone()).unwrap_or_default().into();
            let title = title_value(title);
            let occurrence_index = self.images;
            let id = self.id(out, &SlotContent::Image { url: url.clone(), alt: alt.clone(), title: title.clone(), occurrence_index });
            out.images.push(ImageOccurrence {
                id,
                url,
                alt,
                title,
                occurrence_index,
                placement,
                block: block.source.clone(),
                inline: Some((run, range.clone())),
            });
            self.images += 1;
        }
    }

    fn id(&mut self, out: &mut BlockEntries, content: &SlotContent) -> SlotId {
        let counter = counter(content);
        let occurrence = self.counts.entry(counter).or_default();
        let id = SlotId(format!("{}:{:016x}:{occurrence}", counter.kind, counter.hash).into());
        *occurrence += 1;
        out.counters.push(counter);
        id
    }
}

fn title_value(title: &str) -> Option<Arc<str>> {
    (!title.is_empty()).then(|| title.into())
}

/// The outer image owns its entire alt string, including any nested image alt text.
pub(crate) fn inline_images(inline: &Inline) -> Vec<(&Range<usize>, &Style)> {
    let mut images = inline
        .styles
        .iter()
        .enumerate()
        .filter(|(_, (range, style))| matches!(style, Style::Image { .. }) && inline.text.get(range.clone()).is_some())
        .collect::<Vec<_>>();
    // Styles close inside-out. Order equal ranges with the outer closing style first.
    images.sort_unstable_by_key(|(index, (range, _))| {
        let close_order = if range.is_empty() { *index } else { usize::MAX - *index };
        (range.start, Reverse(range.end), close_order)
    });
    let mut outer: Option<&Range<usize>> = None;
    images
        .into_iter()
        .filter_map(|(_, (range, style))| {
            if outer.is_some_and(|outer| range.start < outer.end) {
                return None;
            }
            outer = Some(range);
            Some((range, style))
        })
        .collect()
}

pub(crate) fn standalone_link(inline: &Inline) -> Option<&str> {
    if inline.styles.iter().any(|(_, style)| matches!(style, Style::Image { .. })) {
        return None;
    }
    inline.styles.iter().find_map(|(range, style)| match style {
        Style::Link(url) if *range == (0..inline.text.len()) => Some(url.as_str()),
        _ => None,
    })
}

fn counter(content: &SlotContent) -> Counter {
    let mut hash = 0xcbf29ce484222325u64;
    let mut field = |text: &str| {
        // Length delimiters distinguish adjacent fields and embedded delimiters.
        for byte in (text.len() as u64).to_le_bytes().into_iter().chain(text.bytes()) {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
        }
    };
    let kind = match content {
        SlotContent::Code { info, .. } => {
            field(&info.info);
            "code"
        }
        SlotContent::Math { .. } => "math",
        SlotContent::Directive { name, attrs, .. } => {
            field(name);
            for (key, value) in attrs.iter() {
                field(key);
                field(value);
            }
            "directive"
        }
        SlotContent::Image { url, alt, title, .. } => {
            field(url);
            field(alt);
            field(title.as_deref().unwrap_or_default());
            "image"
        }
        SlotContent::StandaloneLink { url, label } => {
            field(url);
            field(label);
            "link"
        }
        SlotContent::Video { src, poster } => {
            field(src);
            field(poster.as_deref().unwrap_or_default());
            "video"
        }
    };
    Counter { kind, hash }
}
