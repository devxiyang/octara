mod wrap;

use self::wrap::wrap_text;
use octara_core::model::geometry::{Rect, Size};
use octara_core::model::identity::EntityMap;
use octara_core::model::text::{InlineAttachment, InlineContent, TextAlign};
use octara_core::tree::{NodeId, Tree};
use octara_pipeline::layout::TextMeasure;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WidthPolicy {
    #[default]
    Standard,
    Mode2027,
}

impl WidthPolicy {
    pub(crate) fn glyph(self, cluster: &str) -> (&str, usize) {
        if let [b' '..=b'~'] = cluster.as_bytes() {
            return (cluster, 1);
        }
        if cluster.len() > 128 || cluster.chars().any(|c| c.is_control()) {
            return ("�", 1);
        }
        let width = cluster.width();
        if width == 0 {
            return ("�", 1);
        }
        if self == Self::Standard {
            // Legacy terminals may print every component of a ZWJ emoji.
            let scalar_width: usize = cluster.chars().map(|c| c.width().unwrap_or(0)).sum();
            if width > 2 || scalar_width > width.max(2) {
                return ("�", 1);
            }
        }
        if width > 2 { ("�", 1) } else { (cluster, width) }
    }
}

/// The viewport's layout units per terminal cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnitScale {
    #[default]
    Cell,
    LogicalPx,
}

impl UnitScale {
    pub(crate) fn x(self) -> f32 {
        match self {
            Self::Cell => 1.0,
            Self::LogicalPx => 8.0,
        }
    }

    pub(crate) fn y(self) -> f32 {
        match self {
            Self::Cell => 1.0,
            Self::LogicalPx => 16.0,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Cluster {
    pub byte: usize,
    pub end: usize,
    pub col: usize,
    pub row: usize,
    pub width: usize,
    pub glyph: Glyph,
}

#[derive(Clone, Copy)]
pub(crate) enum Glyph {
    Original,
    Replacement,
    Space,
    Bullet,
    LineBreak,
}

impl Glyph {
    pub fn text<'a>(self, source: &'a str, cluster: &Cluster) -> &'a str {
        match self {
            Self::Original => &source[cluster.byte..cluster.end],
            Self::Replacement => "�",
            Self::Space | Self::LineBreak => " ",
            Self::Bullet => "•",
        }
    }
}

#[derive(Default)]
pub(crate) struct Lines {
    pub clusters: Vec<Cluster>,
    pub rows: usize,
    pub cols: usize,
    widths: Vec<usize>,
    end: (usize, usize),
}

#[derive(Clone, Copy)]
pub(crate) struct TextPlacement {
    align: TextAlign,
    columns: usize,
    scroll_x: usize,
}

impl TextPlacement {
    pub fn new(tree: &Tree, node: NodeId, lines: &Lines, width: f32, scale: UnitScale, placeholder: bool) -> Self {
        let align = tree.text_style(node).align;
        let columns = (width / scale.x()).round().max(0.0) as usize;
        let mut placement = Self { align, columns, scroll_x: 0 };
        if let Some(editor) = tree.editor(node)
            && !editor.multiline
            && !placeholder
            && tree.focus() == Some(node)
            && let Some((_, byte)) = editor.displayed_selection()
        {
            let (col, row) = lines.caret(byte);
            let x = col + placement.alignment(lines, row);
            placement.scroll_x = (x + 1).saturating_sub(columns);
        }
        placement
    }

    fn alignment(self, lines: &Lines, row: usize) -> usize {
        let width = lines.widths.get(row).copied().unwrap_or(0);
        let spare = self.columns.saturating_sub(width);
        match self.align {
            TextAlign::Center => spare / 2,
            TextAlign::End | TextAlign::Right => spare,
            _ => 0,
        }
    }

    pub fn row_origin(self, lines: &Lines, row: usize) -> i32 {
        self.alignment(lines, row) as i32 - self.scroll_x as i32
    }
}

impl Lines {
    pub(crate) fn caret(&self, byte: usize) -> (usize, usize) {
        let index = self.clusters.partition_point(|cluster| cluster.end <= byte);
        self.clusters.get(index).map_or(self.end, |cluster| (cluster.col, cluster.row))
    }

    pub(crate) fn geometry(
        &self,
        origin: octara_core::model::geometry::Point,
        scale: UnitScale,
        placeholder: bool,
        placement: TextPlacement,
    ) -> octara_core::model::text::TextGeometry {
        use octara_core::model::text::{TextFragment, TextGeometry, TextLine};
        let mut lines = Vec::with_capacity(self.rows);
        let mut next = 0;
        let mut byte = 0;
        let sx = scale.x();
        let sy = scale.y();
        for row in 0..self.rows {
            let start = next;
            if !placeholder {
                next += self.clusters[next..].partition_point(|cluster| cluster.row == row);
            }
            let clusters = &self.clusters[start..next];
            let y = row as f32 * sy;
            let x = placement.row_origin(self, row) as f32 * sx;
            let first = byte;
            let mut width = 0.0;
            let fragments = clusters
                .iter()
                .filter_map(|cluster| {
                    byte = cluster.end;
                    if cluster.width == 0 {
                        return None;
                    }
                    let rect = Rect::new(x + cluster.col as f32 * sx, y, cluster.width as f32 * sx, sy);
                    width = rect.right() - x;
                    Some(TextFragment { range: cluster.byte..cluster.end, rect, rtl: false })
                })
                .collect();
            let end = clusters.last().filter(|cluster| cluster.width == 0).map_or(byte, |cluster| cluster.byte);
            lines.push(TextLine { range: first..end, rect: Rect::new(x, y, width, sy), glyph_top: y, glyph_height: sy, fragments });
        }
        TextGeometry { origin, lines: lines.into() }
    }

    pub(crate) fn range_rect(&self, range: &std::ops::Range<usize>, placement: TextPlacement, scale: UnitScale) -> Option<Rect> {
        let start = self.clusters.partition_point(|cluster| cluster.end <= range.start);
        let mut rect: Option<Rect> = None;
        for cluster in self.clusters[start..].iter().take_while(|cluster| cluster.byte < range.end).filter(|cluster| cluster.width != 0) {
            let x = (placement.row_origin(self, cluster.row) as f32 + cluster.col as f32) * scale.x();
            let next = Rect::new(x, cluster.row as f32 * scale.y(), cluster.width as f32 * scale.x(), scale.y());
            rect = Some(rect.map_or(next, |old| {
                let x = old.x.min(next.x);
                Rect::new(x, old.y, old.right().max(next.right()) - x, next.bottom() - old.y)
            }));
        }
        rect
    }

    pub(crate) fn cluster_at(&self, row: usize, col: f32) -> Option<usize> {
        let start = self.clusters.partition_point(|cluster| cluster.row < row);
        self.clusters[start..]
            .iter()
            .take_while(|cluster| cluster.row == row)
            .find(|cluster| (cluster.col as f32..(cluster.col + cluster.width) as f32).contains(&col))
            .map(|cluster| cluster.byte)
    }

    pub(crate) fn byte_at(&self, row: usize, col: f32, end: usize) -> (usize, usize) {
        let start = self.clusters.partition_point(|cluster| cluster.row < row);
        for cluster in &self.clusters[start..] {
            if cluster.row > row {
                return (cluster.byte, cluster.byte);
            }
            if col < (cluster.col + cluster.width) as f32 || cluster.width == 0 {
                let byte = if col - cluster.col as f32 >= cluster.width as f32 / 2.0 { cluster.end } else { cluster.byte };
                return (byte, cluster.byte);
            }
        }
        (end, end)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SourceKey {
    revision: u64,
    wrap: bool,
    multiline: bool,
    secure: bool,
    placeholder: bool,
    caret_room: bool,
}

#[derive(Clone, Copy)]
struct MeasuredCluster {
    byte: usize,
    end: usize,
    width: usize,
    word: usize,
    alphanumeric: bool,
    glyph: Glyph,
}

#[derive(Clone, Copy)]
struct Query {
    known: Option<f32>,
    available: Option<f32>,
    result: Size,
}

struct Measurements {
    key: SourceKey,
    placeholder: Option<Arc<str>>,
    literal_text: Option<Arc<str>>,
    graphemes: Vec<MeasuredCluster>,
    lines: [(usize, Lines); 3],
    recent: usize,
    queries: Vec<Query>,
    exhaustive: bool,
}

impl Measurements {
    fn new(key: SourceKey) -> Self {
        Self {
            key,
            placeholder: None,
            literal_text: None,
            graphemes: Vec::new(),
            lines: std::array::from_fn(|_| (0, Lines::default())),
            recent: 0,
            queries: Vec::new(),
            exhaustive: true,
        }
    }
}

pub struct CellTextMeasure {
    pub(crate) policy: WidthPolicy,
    pub(crate) scale: UnitScale,
    cache: EntityMap<Measurements>,
}

pub(crate) struct Source<'a> {
    pub text: &'a str,
    pub secure: bool,
    pub placeholder: bool,
    placeholder_text: Option<&'a Arc<str>>,
    attachments: &'a [InlineAttachment],
    literal_text: Option<&'a Arc<str>>,
    revision: u64,
    wrap: bool,
    multiline: bool,
    caret_room: bool,
}

impl CellTextMeasure {
    pub fn new(policy: WidthPolicy, scale: UnitScale) -> Self {
        Self { policy, scale, cache: EntityMap::new() }
    }

    pub(crate) fn source(tree: &Tree, node: NodeId) -> Option<Source<'_>> {
        if let Some(editor) = tree.editor(node) {
            let displayed = editor.displayed_rope().as_str();
            let placeholder = displayed.is_empty() && !editor.placeholder.is_empty();
            return Some(Source {
                text: if placeholder { &editor.placeholder } else { displayed },
                secure: editor.is_secure() && !editor.revealed && !placeholder,
                revision: if placeholder || editor.composition().is_some() { editor.document_rev() } else { editor.value_rev() },
                wrap: editor.multiline,
                placeholder,
                placeholder_text: placeholder.then_some(&editor.placeholder),
                attachments: if placeholder { &[] } else { editor.attachments() },
                literal_text: None,
                multiline: editor.multiline,
                caret_room: !placeholder && editor.multiline,
            });
        }
        let slot = tree.text(node)?;
        Some(Source {
            text: &slot.text,
            secure: false,
            revision: slot.text_rev,
            wrap: tree.text_style(node).wrap.allows_soft_wrap(),
            placeholder: false,
            placeholder_text: None,
            attachments: &slot.attachments,
            literal_text: slot.attachments.is_empty().then_some(&slot.text),
            multiline: true,
            caret_room: false,
        })
    }

    pub(crate) fn lines(&mut self, node: NodeId, source: &Source<'_>, width: f32) -> &Lines {
        let width = (width / self.scale.x()).round().max(1.0) as usize;
        let key = SourceKey {
            revision: source.revision,
            wrap: source.wrap,
            multiline: source.multiline,
            secure: source.secure,
            placeholder: source.placeholder,
            caret_room: source.caret_room,
        };
        let measured = self.cache.entry(node).expect("retained text node").or_insert_with(|| Measurements::new(key));
        if measured.key != key
            || measured.placeholder.as_ref() != source.placeholder_text
            || measured.lines.iter().all(|(width, _)| *width == 0)
        {
            let start = if (SourceKey { revision: key.revision, ..measured.key }) == key {
                literal_append_start(measured.literal_text.as_deref(), source, &measured.graphemes)
            } else {
                0
            };
            measured.key = key;
            measured.placeholder = source.placeholder_text.cloned();
            measured.literal_text = source.literal_text.cloned();
            measure_clusters(source, key, self.policy, &mut measured.graphemes, start);
            for (width, lines) in &mut measured.lines {
                if start == 0 {
                    *width = 0;
                } else if *width != 0 {
                    wrap_text(&measured.graphemes, key, *width, lines, start);
                }
            }
        }
        if let Some(index) = measured.lines.iter().position(|(cache_width, _)| *cache_width == width) {
            measured.recent = index;
        } else {
            measured.recent = (measured.recent + 1) % measured.lines.len();
            let (cache_width, lines) = &mut measured.lines[measured.recent];
            *cache_width = width;
            wrap_text(&measured.graphemes, key, width, lines, 0);
        }
        &measured.lines[measured.recent].1
    }

    pub(crate) fn cached_at(&self, node: NodeId, width: f32) -> Option<&Lines> {
        let width = (width / self.scale.x()).round().max(1.0) as usize;
        self.cache.get(node)?.lines.iter().find(|(stored, _)| *stored == width).map(|(_, lines)| lines)
    }

    pub(crate) fn cached(&self, node: NodeId) -> Option<&Lines> {
        self.cache.get(node).map(|measured| &measured.lines[measured.recent].1)
    }

    pub(crate) fn forget(&mut self, node: NodeId) {
        self.cache.remove(node);
    }
}

impl CellTextMeasure {
    fn leaf_size(&mut self, tree: &Tree, node: NodeId, known_width: Option<f32>, content_width: Option<f32>) -> Option<Size> {
        let source = Self::source(tree, node)?;
        let scale = self.scale;
        let width = content_width.or(known_width).unwrap_or(f32::INFINITY);
        let lines = self.lines(node, &source, width);
        let rows = tree.editor(node).map_or(lines.rows, |editor| {
            let (min, max) = editor.rows;
            lines.rows.clamp(usize::from(min), usize::from(max.max(min)))
        });
        // A full-width terminal paragraph occupies the supplied content width
        // under a definite constraint. Intrinsic probes still measure its text.
        let stretch = matches!(tree.layout_style_ref(node).size.width, Some(octara_core::model::style::LayoutLength::Pct(1.0)));
        let width = known_width.or(content_width.filter(|width| stretch && *width > 0.0)).unwrap_or(lines.cols as f32 * scale.x());
        Some(Size::new(width, rows as f32 * scale.y()))
    }
}

impl TextMeasure for CellTextMeasure {
    fn measure(&mut self, tree: &Tree, node: NodeId, known_width: Option<f32>, available_width: Option<f32>) -> Option<Size> {
        self.measure_content(tree, node, known_width, available_width)
    }

    fn measure_content(&mut self, tree: &Tree, node: NodeId, known_width: Option<f32>, content_width: Option<f32>) -> Option<Size> {
        let size = self.leaf_size(tree, node, known_width, content_width)?;
        let measured = self.cache.get_mut(node)?;
        if let Some(query) = measured.queries.iter_mut().find(|query| query.known == known_width && query.available == content_width) {
            query.result = size;
        } else if measured.queries.len() < 12 {
            measured.queries.push(Query { known: known_width, available: content_width, result: size });
        } else {
            measured.exhaustive = false;
        }
        Some(size)
    }

    fn measurements_unchanged(&mut self, tree: &Tree, node: NodeId) -> bool {
        let Some(measured) = self.cache.get_mut(node) else { return false };
        let exhaustive = measured.exhaustive;
        let mut queries = std::mem::take(&mut measured.queries);
        let unchanged = exhaustive
            && !queries.is_empty()
            && queries.iter().all(|query| self.leaf_size(tree, node, query.known, query.available) == Some(query.result));
        if !unchanged {
            // Layout invalidation clears the previous leaf caches.
            queries.clear();
        }
        if let Some(measured) = self.cache.get_mut(node) {
            measured.queries = queries;
            measured.exhaustive = true;
        }
        unchanged
    }

    fn editor_scroll_range(&mut self, tree: &Tree, node: NodeId, width: f32, height: f32) -> f32 {
        let Some(source) = Self::source(tree, node) else { return 0.0 };
        let scale = self.scale;
        (self.lines(node, &source, width).rows as f32 * scale.y() - height).max(0.0)
    }

    fn editor_caret(&mut self, tree: &Tree, node: NodeId, width: f32) -> Option<Rect> {
        let source = Self::source(tree, node)?;
        let (_, byte) = tree.editor(node)?.displayed_selection()?;
        let scale = self.scale;
        let lines = self.lines(node, &source, width);
        let (col, row) = if source.placeholder { (0, 0) } else { lines.caret(byte) };
        let placement = TextPlacement::new(tree, node, lines, width, scale, source.placeholder);
        let x = placement.row_origin(lines, row) as f32 + col as f32;
        Some(Rect::new(x * scale.x(), row as f32 * scale.y(), scale.x(), scale.y()))
    }

    fn link_bounds(&mut self, tree: &Tree, node: NodeId, range: &std::ops::Range<usize>, content: Rect) -> Option<Rect> {
        let source = Self::source(tree, node)?;
        let scale = self.scale;
        let lines = self.lines(node, &source, content.w);
        let placement = TextPlacement::new(tree, node, lines, content.w, scale, false);
        let mut rect = lines.range_rect(range, placement, scale)?;
        rect.x += content.x;
        rect.y += content.y;
        Some(rect)
    }
}

#[derive(Default)]
pub(crate) struct ParagraphMeasure {
    measured: Vec<MeasuredCluster>,
    pub lines: Lines,
}

impl ParagraphMeasure {
    pub fn layout(&mut self, text: &str, cols: usize, policy: WidthPolicy) {
        let source = Source {
            text,
            secure: false,
            placeholder: false,
            placeholder_text: None,
            attachments: &[],
            literal_text: None,
            revision: 0,
            wrap: true,
            multiline: true,
            caret_room: false,
        };
        let key = SourceKey { revision: 0, wrap: true, multiline: true, secure: false, placeholder: false, caret_room: false };
        measure_clusters(&source, key, policy, &mut self.measured, 0);
        wrap_text(&self.measured, key, cols, &mut self.lines, 0);
    }
}

fn literal_append_start(previous: Option<&str>, source: &Source<'_>, clusters: &[MeasuredCluster]) -> usize {
    let Some(previous) = previous else { return 0 };
    if source.literal_text.is_none() || !source.text.strip_prefix(previous).is_some_and(|suffix| suffix.starts_with(' ')) {
        return 0;
    }
    let Some(last) = clusters.last() else { return 0 };
    if last.alphanumeric {
        // Recompute the last word and its original grapheme boundary.
        clusters.iter().rposition(|cluster| !cluster.alphanumeric).map_or(0, |index| index + 1)
    } else {
        clusters.len() - 1
    }
}

fn measure_clusters(source: &Source<'_>, key: SourceKey, policy: WidthPolicy, clusters: &mut Vec<MeasuredCluster>, start: usize) {
    let start_byte = if start == 0 { 0 } else { clusters[start].byte };
    clusters.truncate(start);
    let text = &source.text[start_byte..];
    let mut cluster_at = |offset: usize, grapheme: &str| {
        let byte = start_byte + offset;
        let end = byte + grapheme.len();
        if !key.secure
            && source.attachments.iter().any(|attachment| {
                matches!(attachment.content, InlineContent::Spacer { width: 0.0 })
                    && attachment.range.start < end
                    && byte < attachment.range.end
            })
        {
            return;
        }
        let (glyph, width) = if matches!(grapheme, "\n" | "\r\n" | "\r") && key.multiline && !key.secure {
            (Glyph::LineBreak, 0)
        } else if key.secure {
            (Glyph::Bullet, 1)
        } else if grapheme == "\t" {
            (Glyph::Space, 1)
        } else {
            let (display, width) = policy.glyph(grapheme);
            (if display == grapheme { Glyph::Original } else { Glyph::Replacement }, width)
        };
        let alphanumeric = width == 1 && !key.secure && grapheme.chars().next().is_some_and(char::is_alphanumeric);
        clusters.push(MeasuredCluster { byte, end, width, word: 0, alphanumeric, glyph });
    };
    if text.is_ascii() {
        let mut byte = 0;
        while byte < text.len() {
            let len = if text.as_bytes()[byte..].starts_with(b"\r\n") { 2 } else { 1 };
            cluster_at(byte, &text[byte..byte + len]);
            byte += len;
        }
    } else {
        for (byte, grapheme) in text.grapheme_indices(true) {
            cluster_at(byte, grapheme);
        }
    }

    let mut i = start;
    while i < clusters.len() {
        if clusters[i].alphanumeric {
            let word = clusters[i..].iter().take_while(|cluster| cluster.alphanumeric).count();
            clusters[i].word = word;
            i += word;
        } else {
            i += 1;
        }
    }
}
