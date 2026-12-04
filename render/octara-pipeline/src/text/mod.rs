//! Native font selection, paragraph shaping, and text projection.

mod ascii;
mod balanced;
#[cfg(any(feature = "paint", test))]
mod band;
#[cfg(any(feature = "paint", test))]
pub(crate) use band::TextBand;
mod document;
mod editor_metrics;
#[cfg(all(feature = "paint", any(unix, windows)))]
mod font;
mod font_registry;
pub(crate) mod geometry;
mod inline;
mod layout;
mod line_block;
mod paint;
#[cfg(feature = "paint")]
pub(crate) use paint::TextSink;
mod presentation;
mod shape_cache;

#[cfg(any(feature = "paint", test))]
use self::document::nonnegative;
use self::document::{Document, TextCache};
use self::font_registry::FontRegistry;
use self::shape_cache::{Shape, ShapeInput, ShapeWorker, Shaper, Span};
use crate::projected::DenseProjected;
use octara_core::model::geometry::{Align, Point, Rect, Size};
#[cfg(feature = "paint")]
use octara_core::model::paint::CanvasText;
use octara_core::model::paint::{FontData, Glyph};
#[cfg(any(feature = "paint", test))]
use octara_core::model::paint::{FontFace, GlyphRun};
use octara_core::model::semantics::TextClip;
use octara_core::model::telemetry::{CpuTimer, TextWork};
#[cfg(any(feature = "paint", test))]
use octara_core::model::text::ClauseStyle;
#[cfg(any(feature = "paint", test))]
use octara_core::model::text::{InlineContent, RichSpan, TextAlign, TextStyle, Wrap};
use octara_core::model::text::{TextGeometry, TextLine, TextPreShaper};
#[cfg(any(feature = "paint", test))]
use octara_core::model::theme::{Color, ColorToken};
use octara_core::runtime::layout::LayoutKernel;
use octara_core::tree::{DirtyBitmap, NodeId, RetiredNode, Tree, TreeDelta};
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

#[cfg(all(feature = "paint", any(unix, windows)))]
pub(crate) use font::map_font;

#[derive(Default)]
struct Presentation {
    lines: Arc<[TextLine]>,
    glyphs: Vec<Run>,
    line_runs: Vec<Range<usize>>,
    glyph_count: usize,
    decorations: Vec<Decoration>,
    padding: Vec<SpanEdge>,
    attachments: Vec<(usize, Rect)>,
    pills: Vec<PillPaint>,
    size: Size,
    clip: Option<TextClip>,
}

struct SpanEdge {
    brush: u16,
    anchor: usize,
    rect: Rect,
}

struct PillPaint {
    index: usize,
    rect: Rect,
    #[cfg(any(feature = "paint", test))]
    glyphs: Vec<Run>,
}

struct Decoration {
    #[cfg(any(feature = "paint", test))]
    brush: u16,
    rect: Rect,
}

impl Presentation {
    fn range_rects(&self, range: &Range<usize>, brush: Option<u16>) -> Vec<Rect> {
        let mut rects = geometry::range_rects(&self.lines, range);
        let edges = self.padding.iter().filter(|edge| range.contains(&edge.anchor) && brush.is_none_or(|brush| edge.brush == brush));
        let count = rects.len();
        rects.extend(edges.map(|edge| edge.rect));
        if count != rects.len() {
            geometry::merge_inline_rects(&mut rects);
        }
        rects
    }

    #[cfg(any(feature = "paint", test))]
    fn span_rects(&self, range: &Range<usize>, brush: u16, padding_y: f32) -> impl Iterator<Item = Rect> + '_ {
        self.range_rects(range, Some(brush)).into_iter().filter_map(move |rect| {
            let index = self.lines.binary_search_by(|line| line.rect.y.total_cmp(&rect.y)).ok()?;
            let line = &self.lines[index];
            let top = (line.glyph_top - padding_y).max(rect.y);
            let bottom = (line.glyph_top + line.glyph_height + padding_y).min(rect.bottom());
            (bottom > top).then(|| Rect::new(rect.x, top, rect.w, bottom - top))
        })
    }
}

#[derive(Clone)]
struct Run {
    #[cfg(any(feature = "paint", test))]
    paint: RunPaint,
    glyphs: Arc<[Glyph]>,
    offset: Point,
}

#[cfg(any(feature = "paint", test))]
#[derive(Clone)]
struct RunPaint {
    font: FontFace,
    size: f32,
    coords: Vec<i16>,
    embolden: bool,
    skew: f32,
    brush: u16,
}

#[cfg(any(feature = "paint", test))]
impl Run {
    fn glyph_run(&self, source: NodeId, color: Color, origin: Point) -> GlyphRun {
        GlyphRun {
            source,
            font: self.paint.font.clone(),
            size: self.paint.size,
            coords: self.paint.coords.clone(),
            embolden: self.paint.embolden,
            skew: self.paint.skew,
            color,
            colors: None,
            origin: Point::new(origin.x + self.offset.x, origin.y + self.offset.y),
            glyphs: self.glyphs.clone(),
        }
    }
}

#[derive(Clone)]
struct Projected {
    paint: PaintKey,
}

fn scrolled_editor_origin(layout: &LayoutKernel, node: NodeId, origin: Point) -> Point {
    let offset = layout.visual_scroll_offset(node);
    Point::new(origin.x - offset.x, origin.y - offset.y)
}

#[derive(Clone)]
pub(crate) struct PaintKey {
    presentation: Arc<Presentation>,
    local_origin: Point,
    clip: Option<(Rect, [bool; 2])>,
    caret: Option<Rect>,
    scrolls: bool,
}

impl PaintKey {
    fn viewport_origin(&self, layout: &LayoutKernel, node: NodeId) -> Point {
        if self.scrolls { scrolled_editor_origin(layout, node, self.local_origin) } else { self.local_origin }
    }
}

impl PartialEq for PaintKey {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.presentation, &other.presentation)
            && self.local_origin == other.local_origin
            && self.clip == other.clip
            && self.caret == other.caret
            && self.scrolls == other.scrolls
    }
}

pub struct TextEngine {
    shaper: Shaper,
    worker: ShapeWorker,
    pre_shaper: TextPreShaper,
    work: TextWork,
    layout_time: Option<Duration>,
    measures: DenseProjected<TextCache>,
    documents: DenseProjected<TextCache>,
    projected: DenseProjected<Projected>,
    links: DenseProjected<Vec<Rect>>,
    changed: DirtyBitmap,
    changed_links: DirtyBitmap,
    candidates: DirtyBitmap,
    block_viewport: Option<Rect>,
    needs_projection: bool,
    before_stage: Option<(bool, u64)>,
}

impl TextEngine {
    pub fn register_caches(&self, coordinator: &octara_core::runtime::memory::CacheCoordinator) {
        self.worker.register(coordinator);
    }
}

#[derive(Clone, Copy)]
#[doc(hidden)]
pub struct LayoutTextSource<'a> {
    worker: &'a ShapeWorker,
    measures: &'a DenseProjected<TextCache>,
    documents: &'a DenseProjected<TextCache>,
}

#[doc(hidden)]
pub struct LayoutTextResult {
    work: TextWork,
    measures: Vec<(NodeId, TextCache)>,
    documents: Vec<(NodeId, TextCache)>,
}

impl LayoutTextSource<'_> {
    pub(crate) fn fork(self) -> TextEngine {
        TextEngine::with_worker(self.worker.clone())
    }

    pub(crate) fn copy_node(self, node: NodeId, target: &mut TextEngine) {
        if let Some(cache) = self.measures.get(node) {
            target.measures.insert(node, cache.clone());
        }
        if let Some(cache) = self.documents.get(node) {
            target.documents.insert(node, cache.clone());
        }
    }

    pub(crate) fn collect(self, fork: &TextEngine) -> LayoutTextResult {
        fn changed(previous: &DenseProjected<TextCache>, next: &DenseProjected<TextCache>) -> Vec<(NodeId, TextCache)> {
            next.iter()
                .filter(|&(node, new)| {
                    previous.get(node).is_none_or(|old| {
                        !Arc::ptr_eq(&old.document, &new.document)
                            || old.presentation.as_ref().map(|cached| Arc::as_ptr(&cached.value))
                                != new.presentation.as_ref().map(|cached| Arc::as_ptr(&cached.value))
                    })
                })
                .map(|(node, cache)| (node, cache.clone()))
                .collect()
        }
        LayoutTextResult {
            work: fork.work,
            measures: changed(self.measures, &fork.measures),
            documents: changed(self.documents, &fork.documents),
        }
    }
}

impl TextEngine {
    pub fn new(system_fonts: bool) -> Self {
        Self::with_registry(Arc::new(FontRegistry::new(system_fonts)))
    }

    #[cfg(any(feature = "paint", test))]
    pub(crate) fn fork_for_layout_check(&self) -> Self {
        Self::with_registry(self.shaper.registry().clone())
    }

    fn with_registry(registry: Arc<FontRegistry>) -> Self {
        Self::with_worker(ShapeWorker::new(registry))
    }

    fn with_worker(worker: ShapeWorker) -> Self {
        let shaper = worker.shaper();
        let font_generation = shaper.registry().generation;
        let pre_shaper = {
            let worker = worker.clone();
            TextPreShaper::new(move |request| worker.pre_shape(request))
        };
        Self {
            shaper,
            worker,
            pre_shaper,
            work: TextWork { font_generation, ..TextWork::default() },
            layout_time: None,
            measures: DenseProjected::default(),
            documents: DenseProjected::default(),
            projected: DenseProjected::default(),
            links: DenseProjected::default(),
            changed: DirtyBitmap::default(),
            changed_links: DirtyBitmap::default(),
            candidates: DirtyBitmap::default(),
            block_viewport: None,
            needs_projection: false,
            before_stage: None,
        }
    }

    pub(crate) fn layout_source(&self) -> LayoutTextSource<'_> {
        LayoutTextSource { worker: &self.worker, measures: &self.measures, documents: &self.documents }
    }

    pub(crate) fn warm_layout_presentation(&mut self, tree: &Tree, node: NodeId, width: f32) {
        self.node_presentation(tree, node, width);
    }

    pub(crate) fn merge_layout_result(&mut self, result: LayoutTextResult) {
        self.work.shapes_built += result.work.shapes_built;
        self.work.shape_cache_hits += result.work.shape_cache_hits;
        self.work.documents_built += result.work.documents_built;
        self.work.presentations_built += result.work.presentations_built;
        self.work.measure_probe_hits += result.work.measure_probe_hits;
        self.work.line_breaks += result.work.line_breaks;
        for (node, cache) in result.measures {
            self.measures.insert(node, cache);
        }
        for (node, cache) in result.documents {
            self.documents.insert(node, cache);
        }
    }

    pub fn pre_shaper(&self) -> TextPreShaper {
        self.pre_shaper.clone()
    }

    pub fn begin_stage(&mut self) {
        self.before_stage.get_or_insert((self.needs_projection, self.work.font_generation));
        self.measures.begin();
        self.documents.begin();
        self.projected.begin();
        self.links.begin();
    }

    pub fn commit_stage(&mut self) {
        self.before_stage = None;
        self.measures.commit();
        self.documents.commit();
        self.projected.commit();
        self.links.commit();
    }

    pub fn rollback_stage(&mut self) {
        if let Some((dirty, generation)) = self.before_stage.take() {
            self.needs_projection |= dirty || generation != self.work.font_generation;
        }
        self.measures.rollback();
        self.documents.rollback();
        self.candidates.extend(self.projected.undo_keys());
        self.projected.rollback();
        self.links.rollback();
        self.changed.clear();
        self.changed_links.clear();
    }

    #[cfg(feature = "paint")]
    pub(crate) fn enable_layout_timing(&mut self) {
        self.layout_time.get_or_insert_default();
    }

    #[cfg(feature = "paint")]
    pub(crate) fn take_layout_time(&mut self) -> Duration {
        self.layout_time.as_mut().map_or_else(Default::default, std::mem::take)
    }

    pub(crate) fn time_layout_work<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let start = self.layout_time.is_some().then(CpuTimer::start);
        let result = f(self);
        if let (Some(total), Some(elapsed)) = (&mut self.layout_time, start.and_then(CpuTimer::elapsed)) {
            *total = total.saturating_add(elapsed);
        }
        result
    }

    pub fn work(&self) -> TextWork {
        self.work
    }

    /// Clear retired measurement and document slots before layout can reuse their indices.
    pub fn retire(&mut self, delta: &TreeDelta) {
        for &retired in &delta.retired {
            if let RetiredNode::Destroyed(node) = retired {
                self.documents.remove(node);
                self.measures.remove(node);
            }
        }
    }

    pub(crate) fn set_font_preferences(&mut self, preferences: &octara_core::model::window::SystemPreferences) {
        if let Some(registry) = self.shaper.registry().with_preferences(&preferences.locale, preferences.bold_text) {
            self.update_font_registry(registry);
        }
    }

    fn update_font_registry(&mut self, registry: FontRegistry) {
        self.work.font_generation = registry.generation;
        self.worker.update(Arc::new(registry));
        self.shaper = self.worker.shaper();
        self.needs_projection = true;
    }

    pub fn register_font(&mut self, data: FontData, scripts: &[[u8; 4]]) -> bool {
        let Some(registry) = self.shaper.registry().register(data, scripts) else { return false };
        self.update_font_registry(registry);
        true
    }

    #[cfg(feature = "paint")]
    pub(crate) fn can_reuse_projection(&self) -> bool {
        !self.needs_projection && self.candidates.is_empty()
    }

    #[cfg(feature = "paint")]
    pub(crate) fn clear_project_changes(&mut self) {
        self.changed.clear();
        self.changed_links.clear();
    }

    pub(crate) fn font_generation(&self) -> u64 {
        self.work.font_generation
    }

    pub(crate) fn project(&mut self, tree: &Tree, delta: &TreeDelta, layout: &LayoutKernel) {
        self.changed.clear();
        self.changed_links.clear();
        for &retired in &delta.retired {
            if let RetiredNode::Destroyed(node) = retired {
                self.projected.remove(node);
                self.remove_link(node);
            }
        }
        let mut changed = std::mem::take(&mut self.candidates);
        changed.union_with(layout.local_changed());
        let viewport = layout.viewport_bounds();
        let moved_viewport = self.block_viewport.replace(viewport) != Some(viewport)
            || !layout.scroll_changed().is_empty()
            || !delta.scroll_dirty.is_empty();
        if moved_viewport || !layout.changed().is_empty() {
            changed.extend(self.documents.iter().filter_map(|(node, cache)| {
                (cache.document.blocks.is_some() && (moved_viewport || layout.changed().contains(&node))).then_some(node)
            }));
        }
        changed.union_with(&delta.layout_dirty);
        changed.union_with(&delta.editor_dirty);
        if std::mem::take(&mut self.needs_projection) {
            changed.extend(self.projected.keys());
        }
        let mut deferred = DirtyBitmap::default();
        for node in changed.iter() {
            if tree.text(node).is_none() && tree.editor(node).is_none() {
                continue;
            }
            if layout.text_resize_deferred(tree, node) {
                deferred.insert(node);
                continue;
            }
            self.work.nodes_projected += 1;
            let Some(content) = layout.local_content(node) else {
                if self.projected.remove(node) {
                    self.changed.insert(node);
                }
                if let Some(text) = tree.text(node) {
                    for link in &text.links {
                        self.remove_link(*link);
                    }
                }
                if tree.editor(node).is_some_and(|editor| editor.is_secure()) {
                    self.documents.remove(node);
                }
                continue;
            };
            let presentation = self.viewport_presentation(tree, layout, node, content.w).expect("shown text has a document");
            let caret = if tree.focus() == Some(node) { self.editor_caret_in_content(tree, node, content.w) } else { None };
            let previous = self.projected.get(node);
            let scrolls = tree.editor(node).is_some() && layout.scroll_range(node).is_some();
            let (local_origin, clip) = if tree.editor(node).is_some() {
                let origin = self.editor_origin(tree, node, content, &presentation, caret);
                (origin, Some((content, [true, true])))
            } else {
                let origin = leaf_origin(tree, node, content, presentation.size.height);
                let axes = layout.clip_axes(node);
                (origin, layout.local_client(node).filter(|_| axes != [false; 2]).map(|clip| (clip, axes)))
            };
            let paint = PaintKey { presentation, local_origin, clip, caret, scrolls };
            let projected_changed = previous.is_none_or(|previous| previous.paint != paint);
            if let Some(text) = tree.text(node) {
                for &link in &text.links {
                    let Some(link_slot) = tree.link(link) else { continue };
                    let rects: Vec<_> = paint
                        .presentation
                        .range_rects(&link_slot.range, None)
                        .into_iter()
                        .map(|rect| geometry::translate(rect, paint.local_origin))
                        .collect();
                    if rects.is_empty() {
                        self.remove_link(link);
                    } else if self.links.get(link) != Some(&rects) {
                        self.links.insert(link, rects);
                        self.changed_links.insert(link);
                    }
                }
            }
            if projected_changed {
                self.changed.insert(node);
                self.projected.insert(node, Projected { paint });
            }
        }
        changed.clear();
        self.candidates = if deferred.is_empty() { changed } else { deferred };
    }

    pub fn geometry(&self, node: NodeId, layout: &LayoutKernel) -> Option<TextGeometry> {
        let paint = &self.projected.get(node)?.paint;
        let origin = paint.viewport_origin(layout, node);
        let bounds = layout.bounds(node)?;
        Some(TextGeometry { origin: Point::new(bounds.x + origin.x, bounds.y + origin.y), lines: paint.presentation.lines.clone() })
    }

    pub fn local_geometry(&self, node: NodeId) -> Option<TextGeometry> {
        let projected = self.projected.get(node)?;
        let geometry = TextGeometry { origin: projected.paint.local_origin, lines: projected.paint.presentation.lines.clone() };
        let Some((document, width, layout)) = self.block_presentation(node) else { return Some(geometry) };
        let blocks = document.blocks.as_ref()?;
        // AccessKit exposes complete text runs up to this same source-size limit.
        if blocks.text_len() > 64 * 1024 {
            return Some(geometry);
        }
        let mut scratch = Self::with_worker(self.worker.clone());
        let presentation = blocks.present(&mut scratch, document.style, width, layout, blocks.all_lines());
        Some(TextGeometry { lines: presentation.lines, ..geometry })
    }

    pub fn clipped(&self) -> Vec<(NodeId, TextClip)> {
        let mut clipped: Vec<_> =
            self.projected.iter().filter_map(|(node, projected)| Some((node, projected.paint.presentation.clip?))).collect();
        clipped.sort_unstable_by_key(|&(node, _)| node);
        clipped
    }

    pub fn changed(&self) -> &DirtyBitmap {
        &self.changed
    }

    pub fn link_contains(&self, node: NodeId, layout: &LayoutKernel, pos: Point) -> bool {
        self.link_window_rects(node, layout).any(|rect| rect.contains(pos))
    }

    pub(crate) fn link_window_rects(&self, node: NodeId, layout: &LayoutKernel) -> impl Iterator<Item = Rect> + '_ {
        let origin = layout
            .bounds(node)
            .zip(layout.placed_geometry(node))
            .map_or(Point::default(), |(bounds, layout)| Point::new(bounds.x - layout.rect.x, bounds.y - layout.rect.y));
        self.links.get(node).into_iter().flatten().map(move |rect| geometry::translate(*rect, origin))
    }

    fn remove_link(&mut self, node: NodeId) {
        if self.links.remove(node) {
            self.changed_links.insert(node);
        }
    }

    pub(crate) fn changed_links(&self) -> &DirtyBitmap {
        &self.changed_links
    }

    pub(crate) fn link_local_bounds(&self, node: NodeId) -> Option<Rect> {
        geometry::union(self.links.get(node)?.iter().copied())
    }
}

fn leaf_origin(tree: &Tree, node: NodeId, content: Rect, text_height: f32) -> Point {
    let spare = (content.h - text_height).max(0.0);
    let offset = match tree.layout_style_ref(node).text_block_align() {
        Align::Start | Align::Stretch => 0.0,
        Align::Center => spare * 0.5,
        Align::End => spare,
    };
    Point::new(content.x, content.y + offset)
}

fn doc_selection(tree: &Tree, node: NodeId) -> Option<Range<usize>> {
    let region = tree.region_of(node)?;
    let selection = tree.doc_selection(region)?;
    let [(anchor, start), (focus, end)] = selection;
    if anchor == focus {
        return (node == anchor && tree.valid_doc_selection(region, selection)).then_some(start.min(end)..start.max(end));
    }
    tree.selected_text_ranges(region, selection)?.into_iter().find_map(|(selected, range)| (selected == node).then_some(range))
}

#[cfg(test)]
mod tests;
