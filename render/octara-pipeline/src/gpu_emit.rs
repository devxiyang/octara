//! Transactional writes of typed primitive pages and spatial descriptors.

mod bands;
mod geometry;
mod node;
mod spatial;

pub use geometry::NativeCutoutGeometry;
pub(crate) use geometry::{source_point, world_rect};
pub(crate) use node::radius;

use node::{BuildNode, NodePage, PendingAssets};
use octara_model::geometry::WindowViewport;
use octara_model::identity::{EntityMap, ExitTicket};
use octara_model::input::HostReply;
use octara_model::motion::Curve;
use octara_model::paint::Image;
use octara_model::telemetry::PaintMetrics;
use octara_model::theme::{Color, ColorToken};
use octara_render::abi::{
    ChunkBounds, NO_SPATIAL_NODE, PRIMS_PER_PAGE, PrimHeader, PrimPayload, SCENE_HAS_NATIVE_CUTOUT, SPATIAL_HAS_CLIP, SPATIAL_TRANSFORM_2D,
    SpatialNode,
};
use octara_render::pages::{EpochReclaimer, GpuScene, PageError, PageId};
use octara_tree::arbiter::{ScrollbarHit, ScrollbarKey};
use octara_tree::{DirtyBitmap, NodeId, RetiredNode, Tree, TreeDelta};
use smallvec::SmallVec;
use std::time::Duration;

use crate::layout::LayoutKernel;
use crate::text::TextEngine;

#[derive(Default)]
pub struct GpuProjection {
    pub scene: GpuScene,
    pub viewport: WindowViewport,
    nodes: EntityMap<SceneNode>,
    sources: Vec<Option<NodeId>>,
    revision: u64,
    pub(crate) sampled_at: f64,
    cutout_nodes: SmallVec<[NodeId; 4]>,
    free_chunks: Vec<u32>,
    text_bands: EntityMap<crate::text::TextBand>,
    background: Option<Color>,
}

#[derive(Default)]
struct SceneNode {
    pages: SmallVec<[PageId; 2]>,
    scrollbars: [Option<usize>; 2],
    scrollbar_page: Option<PageId>,
    motion: [Option<usize>; 2],
    reveal: Option<usize>,
    anchor: Option<usize>,
    paragraph: Option<usize>,
    words: Vec<usize>,
    selection: Option<usize>,
    cutout: bool,
    z: i32,
    selection_page: Option<PageId>,
}

impl GpuProjection {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn page_source(&self, page: PageId, primitive_index: usize) -> Option<NodeId> {
        let page = page.index() as usize;
        (primitive_index < self.scene.page_descs().get(page)?.primitive_count())
            .then(|| self.sources.get(page).copied().flatten())
            .flatten()
    }

    pub fn primitives(&self) -> impl DoubleEndedIterator<Item = (Option<NodeId>, &PrimHeader, &PrimPayload)> {
        self.scene.page_order().iter().flat_map(|&page| {
            let desc = self.scene.page_descs()[page.index() as usize];
            let segment = self.scene.segment(desc.segment_index()).expect("active page segment");
            let begin_header = desc.page_in_segment as usize * PRIMS_PER_PAGE;
            let begin_payload = desc.payload_page_slot as usize * PRIMS_PER_PAGE;
            let count = desc.primitive_count();
            let source = self.sources[page.index() as usize];
            segment.headers()[begin_header..begin_header + count]
                .iter()
                .zip(&segment.payloads()[begin_payload..begin_payload + count])
                .map(move |(header, payload)| (source, header, payload))
        })
    }

    fn retire_page(&mut self, page: PageId, epoch: u64) {
        let index = page.index() as usize;
        self.free_chunks.push(self.scene.page_descs()[index].chunk_id);
        self.scene.free_page(page, epoch).expect("active page");
        self.sources[index] = None;
    }

    fn touch(&mut self) {
        self.scene.mark_descriptors_changed();
        self.revision = self.revision.checked_add(1).expect("GPU projection revision exhausted");
    }

    fn upsert_page(&mut self, source: NodeId, page: Option<PageId>, content: &NodePage) -> Result<PageId, PageError> {
        let spatial_id = content.spatial_id;
        let local_bounds = content.bounds;
        let page = match page {
            Some(page) => {
                self.scene.write_page(page, local_bounds, &content.primitives)?;
                page
            }
            None => {
                let chunk = ChunkBounds { spatial_id, local_bounds, ..ChunkBounds::default() };
                let chunk_id = match self.free_chunks.pop() {
                    Some(id) => {
                        self.scene.chunk_bounds[id as usize] = chunk;
                        id
                    }
                    None => {
                        let id = self.scene.chunk_bounds.len() as u32;
                        self.scene.chunk_bounds.push(chunk);
                        id
                    }
                };
                self.scene.alloc_page(spatial_id, chunk_id, local_bounds, &content.primitives)?
            }
        };
        let index = page.index() as usize;
        let chunk = self.scene.page_descs()[index].chunk_id as usize;
        self.scene.chunk_bounds[chunk].local_bounds = local_bounds;
        if self.sources.len() <= index {
            self.sources.resize(index + 1, None);
        }
        self.sources[index] = Some(source);
        Ok(page)
    }
}

#[derive(Default)]
pub(crate) struct GpuEmitter {
    staged: EntityMap<BuildNode>,
    dirty: DirtyBitmap,
    rebuild: DirtyBitmap,
    descriptor: DirtyBitmap,
    retired: Vec<NodeId>,
    exits: EntityMap<ExitMotion>,
    ordered_nodes: Vec<OrderEntry>,
    staged_order: Option<Vec<OrderEntry>>,
    order_scratch: Vec<PageId>,
    assets: PendingAssets,
    spare_pages: Vec<Vec<NodePage>>,
    spare_words: Vec<Vec<node::DraftWord>>,
    epoch: EpochReclaimer,
    image_generation: u64,
    staged_image_generation: Option<u64>,
    viewport: Option<WindowViewport>,
    background: Option<Color>,
    metrics: PaintMetrics,
    hovered: Option<ScrollbarKey>,
    dragged: Option<ScrollbarKey>,
    scrollbar_dirty: DirtyBitmap,
    window_active: Option<bool>,
    staged_window_active: bool,
    selection_colors: Vec<(usize, u32)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct OrderEntry {
    node: NodeId,
    scrollbars: bool,
}

struct ExitMotion {
    ticket: ExitTicket,
    deadline: f64,
}

#[derive(Default)]
pub(crate) struct EmitFeedback {
    pub replies: Vec<HostReply>,
    pub deadline: Option<Duration>,
}

pub(crate) struct BuildOptions {
    pub viewport: WindowViewport,
    pub now: f64,
    pub window_active: bool,
    pub transparent: bool,
    pub reduced_motion: bool,
    pub hovered: Option<ScrollbarKey>,
    pub dragged: Option<ScrollbarKey>,
}

impl GpuEmitter {
    pub(crate) fn project(
        &mut self,
        visible: &GpuProjection,
        tree: &Tree,
        delta: &TreeDelta,
        layout: &LayoutKernel,
        text: &mut TextEngine,
        mut options: BuildOptions,
    ) -> Result<EmitFeedback, PageError> {
        self.viewport = Some(options.viewport);
        options.hovered = self.hovered;
        options.dragged = self.dragged;
        self.staged_window_active = options.window_active;
        if self.window_active != Some(options.window_active) {
            self.selection_colors.clear();
            for (node, record) in visible.nodes.iter() {
                if let Some(index) = record.selection
                    && visible.scene.selections[index].output_capacity != 0
                    && tree.is_live(node)
                {
                    let theme = tree.theme_at(node);
                    let color = if options.window_active {
                        theme.get(ColorToken::Selection)
                    } else {
                        ColorToken::TextSubtle.alpha(0.28).resolve(theme).0
                    };
                    self.selection_colors.push((index, node::packed(color)));
                }
            }
        }
        let mut full = std::mem::take(&mut self.rebuild);
        full.union_with(&delta.paint_dirty);
        full.union_with(text.changed());
        full.union_with(&delta.editor_dirty);
        full.extend(delta.created.iter().copied());
        let mut spatial_only = std::mem::take(&mut self.descriptor);
        for (node, change) in layout.paint_changes() {
            spatial_only.insert(node);
            if change.local {
                full.insert(node);
            }
        }
        spatial_only.union_with(&delta.scroll_dirty);
        spatial_only.union_with(layout.scroll_changed());
        spatial_only.union_with(&self.scrollbar_dirty);
        spatial_only.union_with(&delta.overlay_dirty);
        let topology = self.ordered_nodes.is_empty()
            || !delta.topology_dirty.is_empty()
            || !delta.retired.is_empty()
            || delta.paint_dirty.iter().any(|node| {
                self.staged.get(node).map(|draft| draft.z).or_else(|| visible.nodes.get(node).map(|node| node.z))
                    != Some(tree.stacking_key(node).1)
            });
        if topology {
            let mut order = self.staged_order.take().unwrap_or_default();
            order.clear();
            let mut stack = SmallVec::<[OrderEntry; 16]>::new();
            stack.push(OrderEntry { node: tree.root(), scrollbars: false });
            while let Some(entry) = stack.pop() {
                order.push(entry);
                if !entry.scrollbars {
                    stack.push(OrderEntry { scrollbars: true, ..entry });
                    stack.extend(crate::paint_order(tree, entry.node).iter().rev().map(|&node| OrderEntry { node, scrollbars: false }));
                }
            }
            if self.ordered_nodes.is_empty() {
                full.extend(order.iter().filter(|entry| !entry.scrollbars).map(|entry| entry.node));
            }
            self.staged_order = Some(order);
        }

        let generation = Image::pixel_generation();
        if generation != self.staged_image_generation.unwrap_or(self.image_generation) {
            for (node, _) in tree.nodes().filter(|(node, _)| tree.is_live(*node)) {
                if tree.image(node).is_some() || tree.canvas(node).is_some() || tree.text(node).is_some() || tree.editor(node).is_some() {
                    full.insert(node);
                }
            }
            self.staged_image_generation = Some(generation);
        }
        self.background = (!options.transparent).then(|| tree.theme().get(ColorToken::Background));
        if visible.background != self.background || (self.background.is_some() && visible.viewport.size != options.viewport.size) {
            full.insert(tree.root());
        }

        if !layout.changed().is_empty() || !delta.scroll_dirty.is_empty() || visible.viewport.size != options.viewport.size {
            bands::refresh(visible, tree, layout, text, &mut full);
        }
        spatial_only.union_with(&full);
        for node in spatial_only.iter() {
            if !tree.is_live(node) {
                continue;
            }
            let mut draft = self.staged.remove(node).unwrap_or_default();
            draft.z = tree.stacking_key(node).1;
            spatial::update(
                &mut draft,
                tree,
                layout,
                text,
                node,
                &options,
                visible.nodes.get(node).and_then(|_| {
                    let spatial = visible.scene.spatial_nodes.get(node.index() as usize).copied()?;
                    let track = visible.scene.tracks.get(spatial.track_opacity_id as usize).copied();
                    Some((spatial, track))
                }),
            );
            if full.contains(&node) {
                if draft.pages.capacity() == 0 {
                    draft.pages = self.spare_pages.pop().unwrap_or_default();
                }
                if draft.words.capacity() == 0 {
                    draft.words = self.spare_words.pop().unwrap_or_default();
                }
                draft.active_pages = 0;
                draft.words.clear();
                draft.paragraph = None;
                draft.selection = None;
                draft.bar_lanes = [None; 2];
                draft.cutout = false;
                node::build(
                    &mut draft,
                    &visible.scene,
                    &mut self.assets,
                    text,
                    node::NodeContext { tree, layout, node, options: &options },
                );
                draft.has_geometry = true;
            }
            self.staged.insert(node, draft);
            self.dirty.insert(node);
        }
        full.clear();
        spatial_only.clear();
        self.rebuild = full;
        self.descriptor = spatial_only;
        let mut feedback = EmitFeedback::default();
        for (_, exit) in self.exits.iter() {
            if (exit.deadline <= options.now || options.reduced_motion) && tree.accepts_exit(exit.ticket) {
                feedback.replies.push(HostReply::ExitFinished(exit.ticket));
            } else if tree.accepts_exit(exit.ticket) {
                let deadline = Duration::from_secs_f64(exit.deadline);
                feedback.deadline = Some(feedback.deadline.map_or(deadline, |other| other.min(deadline)));
            }
        }
        for &retired in &delta.retired {
            let node = retired.node();
            self.staged.remove(node);
            self.dirty.remove(node);
            match retired {
                RetiredNode::Destroyed(node) => self.retired.push(node),
                RetiredNode::Exiting { ticket, .. } if tree.accepts_exit(ticket) => {
                    let exit = if options.reduced_motion { None } else { stage_exit(self, visible, tree, ticket, options.now) };
                    if let Some(deadline) = exit {
                        let deadline = Duration::from_secs_f64(deadline);
                        feedback.deadline = Some(feedback.deadline.map_or(deadline, |other| other.min(deadline)));
                    } else {
                        feedback.replies.push(HostReply::ExitFinished(ticket));
                    }
                }
                RetiredNode::Exiting { .. } => {}
            }
        }
        let page_growth = self
            .staged
            .iter()
            .map(|(node, draft)| {
                let owned = visible.nodes.get(node).map_or(0, |node| node.pages.len());
                draft.active_pages.saturating_sub(owned)
            })
            .sum();
        if !visible.scene.can_allocate_pages(page_growth) {
            return Err(PageError::Capacity);
        }
        Ok(feedback)
    }

    pub(crate) fn commit(&mut self, projection: &mut GpuProjection, epoch: u64) {
        // The CPU page bytes are consumed synchronously by backend upload. GPU commands use the
        // backend's independently fenced segment buffers.
        self.epoch.complete(epoch);
        projection.scene.reclaim_pages(&self.epoch);
        let mut changed = self.assets.commit(&mut projection.scene);
        for (index, color) in self.selection_colors.drain(..) {
            let selection = &mut projection.scene.selections[index];
            if selection.color != color {
                selection.color = color;
                changed = true;
            }
        }
        self.window_active = Some(self.staged_window_active);
        let mut order_dirty = false;
        if let Some(order) = self.staged_order.take() {
            order_dirty = self.ordered_nodes != order;
            self.ordered_nodes = order;
        }
        for node in self.retired.drain(..) {
            self.exits.remove(node);
            projection.text_bands.remove(node);
            if let Some(record) = projection.nodes.remove(node) {
                for &page in &record.pages {
                    projection.retire_page(page, epoch);
                }
                spatial::retire(projection, node, &record);
                projection.cutout_nodes.retain(|source| *source != node);
                order_dirty = true;
                changed = true;
            }
        }
        for node in self.dirty.iter() {
            let Some(mut draft) = self.staged.remove(node) else { continue };
            if let Some((ticket, deadline)) = draft.exit {
                self.exits.insert(node, ExitMotion { ticket, deadline });
                order_dirty = true;
            }
            let mut record = projection.nodes.remove(node).unwrap_or_default();
            if draft.has_geometry {
                bands::commit(projection, node, draft.text_band.take());
                let old_count = record.pages.len();
                for (index, page) in draft.pages.iter().take(draft.active_pages).enumerate() {
                    let existing = record.pages.get(index).copied();
                    if let Some(id) = existing
                        && page_matches(&projection.scene, id, page)
                    {
                        continue;
                    }
                    let id = projection.upsert_page(node, existing, page).expect("preflighted page write");
                    if existing.is_none() {
                        record.pages.push(id);
                        order_dirty = true;
                    }
                    self.metrics.drawings_compiled = self.metrics.drawings_compiled.saturating_add(1);
                    changed = true;
                }
                if old_count > draft.active_pages {
                    for page in record.pages.drain(draft.active_pages..) {
                        projection.retire_page(page, epoch);
                    }
                    order_dirty = true;
                    changed = true;
                }
                let scrollbar_page = draft.bar_lanes.into_iter().flatten().next().map(|(page, _)| record.pages[page]);
                order_dirty |= scrollbar_page != record.scrollbar_page;
                record.scrollbar_page = scrollbar_page;
                if draft.cutout != record.cutout {
                    if draft.cutout {
                        projection.cutout_nodes.push(node);
                    } else {
                        projection.cutout_nodes.retain(|source| *source != node);
                    }
                    record.cutout = draft.cutout;
                }
            }
            changed |= spatial::commit(projection, node, &mut draft, &mut record);
            if (1..=64).contains(&draft.pages.capacity()) && self.spare_pages.len() < 32 {
                self.spare_pages.push(draft.pages);
            }
            if draft.words.capacity() > 0 && self.spare_words.len() < 32 {
                draft.words.clear();
                self.spare_words.push(draft.words);
            }
            record.z = draft.z;
            projection.nodes.insert(node, record);
        }
        if order_dirty {
            self.order_scratch.clear();
            for entry in &self.ordered_nodes {
                if let Some(record) = projection.nodes.get(entry.node) {
                    if entry.scrollbars {
                        self.order_scratch.extend(record.scrollbar_page);
                    } else {
                        self.order_scratch.extend(record.pages.iter().copied().filter(|&page| Some(page) != record.scrollbar_page));
                    }
                }
            }
            self.order_scratch.extend(
                self.exits
                    .iter()
                    .filter(|(node, _)| !self.ordered_nodes.iter().any(|entry| entry.node == *node))
                    .filter_map(|(node, _)| projection.nodes.get(node))
                    .flat_map(|node| node.pages.iter().copied()),
            );
            projection.scene.replace_page_order(&self.order_scratch).expect("complete scene page order");
        }
        if !projection.cutout_nodes.is_empty() {
            projection.scene.flags |= SCENE_HAS_NATIVE_CUTOUT;
        } else {
            projection.scene.flags &= !SCENE_HAS_NATIVE_CUTOUT;
        }
        if let Some(viewport) = self.viewport.take() {
            projection.viewport = viewport;
            projection.background = self.background;
        }
        if changed || order_dirty {
            for (_, record) in projection.nodes.iter() {
                if let Some((index, page)) = record.selection.zip(record.selection_page)
                    && let Some(position) = projection.scene.page_order().iter().position(|&candidate| candidate == page)
                {
                    projection.scene.selections[index].output_page_order = position as u32;
                }
            }
            projection.touch();
        }
        if let Some(generation) = self.staged_image_generation.take() {
            self.image_generation = generation;
        }
        self.dirty.clear();
        self.scrollbar_dirty.clear();
    }

    pub(crate) fn rollback(&mut self) {
        for node in self.dirty.iter() {
            self.staged.remove(node);
        }
        self.dirty.clear();
        self.staged_order = None;
        self.retired.clear();
        self.viewport = None;
        self.assets.clear();
        self.staged_image_generation = None;
        self.selection_colors.clear();
    }

    pub(crate) fn metrics(&self) -> PaintMetrics {
        self.metrics
    }

    pub(crate) fn scrollbar_hit(
        &self,
        tree: &Tree,
        layout: &LayoutKernel,
        node: NodeId,
        pos: octara_model::geometry::Point,
    ) -> Option<ScrollbarHit> {
        spatial::scrollbar_hit(tree, layout, node, pos, self.hovered, self.dragged)
    }

    pub(crate) fn set_scrollbar_focus(&mut self, hovered: Option<ScrollbarKey>, dragged: Option<ScrollbarKey>) -> bool {
        if (self.hovered, self.dragged) == (hovered, dragged) {
            return false;
        }
        for key in [self.hovered, self.dragged, hovered, dragged].into_iter().flatten() {
            self.scrollbar_dirty.insert(key.node);
        }
        self.hovered = hovered;
        self.dragged = dragged;
        true
    }
}

fn stage_exit(emitter: &mut GpuEmitter, visible: &GpuProjection, tree: &Tree, ticket: ExitTicket, now: f64) -> Option<f64> {
    let record = visible.nodes.get(ticket.node)?;
    if record.pages.is_empty() || record.cutout {
        return None;
    }
    let world = visible.static_world(ticket.node.index())?;
    let authored = tree.visual(ticket.node).motion.opacity;
    let duration = match authored {
        Curve::Fade(duration) | Curve::EaseOut(duration) => duration,
        Curve::Spring(spring) => spring.duration * 3.0,
        Curve::Instant => return None,
    };
    let deadline = now + f64::from(duration);
    let mut track =
        spatial::motion(authored, now, [world.world_opacity, 0.0, 0.0, 0.0], [0.0; 4], octara_model::motion::PropClass::Opacity)?;
    track.duration_s = duration;
    let [x, y] = world.world_origin;
    let [sx, sy] = world.world_scale;
    let clip = world.world_clip;
    let spatial = SpatialNode {
        parent: NO_SPATIAL_NODE,
        base_opacity: 1.0,
        local_origin: [x, y],
        local_scale: [sx, sy],
        local_clip: [(clip[0] - x) / sx, (clip[1] - y) / sy, (clip[2] - x) / sx, (clip[3] - y) / sy],
        flags: SPATIAL_HAS_CLIP | SPATIAL_TRANSFORM_2D,
        ..spatial::inactive_spatial()
    };
    emitter
        .staged
        .insert(ticket.node, BuildNode { exit: Some((ticket, deadline)), tracks: [None, Some(track)], spatial, ..BuildNode::default() });
    emitter.dirty.insert(ticket.node);
    Some(deadline)
}

fn page_matches(scene: &GpuScene, id: PageId, page: &NodePage) -> bool {
    let desc = scene.page_descs()[id.index() as usize];
    if desc.primitive_count() != page.primitives.len() || desc.local_bounds != page.bounds || desc.spatial_id != page.spatial_id {
        return false;
    }
    let segment = scene.segment(desc.segment_index()).expect("active page segment");
    let base = desc.page_in_segment as usize * PRIMS_PER_PAGE;
    page.primitives.iter().enumerate().all(|(lane, (header, payload))| {
        let old = segment.headers()[base + lane];
        old == PrimHeader { payload_slot: lane as u32, ..*header }
            && segment.payloads()[desc.payload_page_slot as usize * PRIMS_PER_PAGE + lane] == *payload
    })
}
