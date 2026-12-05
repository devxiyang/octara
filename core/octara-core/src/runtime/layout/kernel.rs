//! Incremental layout scheduling and projection lifecycle.

mod invalidation;

use super::anchor::{AnchorIndex, AnchorPlacement, Fit, NaturalSize, isolated_anchor};
use super::column::NodeColumn;
use super::compute::{BoundaryProbes, BoundaryState, Compute, is_measure_leaf};
use super::slots::{SlotConstraints, virtual_parent};
use super::text::{LayoutText, TextMeasure};
use super::viewport::{ContentAnchor, EditorProjection, Frame, rect_size};
use super::work::SubtreeWork;
use crate::model::geometry::{Rect, Size, Vec2, WindowViewport};
use crate::model::identity::EntityMap;
use crate::model::overlay::AnchorTarget;
use crate::model::scroll::ScrollAxes;
use crate::model::style::{Contain, State};
use crate::model::telemetry::LayoutWork;
use crate::model::text::TextStyle;
use crate::runtime::layout::projected::DenseProjected;
use crate::tree::{DirtyBitmap, NodeId, NodeKind, RetiredNode, RuntimeOp, Tree, TreeDelta};
use smallvec::SmallVec;
use std::{collections::BTreeSet, sync::RwLock, time::Duration};

#[derive(Clone, Copy, PartialEq)]
enum Measurement {
    SingleLine(f32),
    FixedRows { rows: u16, line_height: f32 },
    Multiline { value_rev: u64, secure: bool, rows: (u16, u16), style: TextStyle },
    Text { revision: u64, style: TextStyle, mono: &'static str },
    Leaf(u32),
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(super) struct LayoutFlags: u16 {
        const DIRTY = 1 << 0;
        const SUBTREE_DIRTY = 1 << 1;
        const BOUNDARY_IMPLICIT = 1 << 2;
        const BOUNDARY_EXPLICIT = 1 << 3;
        const HAS_ESCAPING_OOF = 1 << 4;
        const LIVE = 1 << 5;
        const DEFERRED_RESIZE_DIRTY = 1 << 6;
    }
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub(super) struct LayoutMeta {
    pub(super) layout_epoch: u32,
    pub(super) flags: LayoutFlags,
    depth: u16,
    inputs: Option<LayoutDependencies>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct LayoutDependencies {
    flow: u64,
    layout: u32,
    style: u32,
    parent: Option<NodeId>,
    virtual_port: bool,
}

#[derive(Default)]
pub struct LayoutKernel {
    pub(super) meta: NodeColumn<LayoutMeta>,
    pub(super) calc_terms: super::calc::CalcTerms,
    pub(super) layouts: NodeColumn<taffy::Layout>,
    pub(super) caches: NodeColumn<Box<taffy::Cache>>,
    pub(super) boundary_states: EntityMap<Box<BoundaryState>>,
    pub(super) boundary_probes: EntityMap<Box<BoundaryProbes>>,
    pub(super) hoisted_oof: EntityMap<SmallVec<[NodeId; 2]>>,
    pub(super) hoisted_by: EntityMap<NodeId>,
    pub(super) grid_info: EntityMap<taffy::DetailedLayoutInfo<String>>,
    pub(super) virtual_axes: EntityMap<ScrollAxes>,
    pub(super) virtual_slots: EntityMap<SlotConstraints>,
    topology_scratch: DirtyBitmap,
    projection_scratch: Projection,
    pub(super) epoch: u32,
    dirty_roots: BTreeSet<(u16, NodeId)>,
    dirty_caches: DirtyBitmap,
    layout_touched: DirtyBitmap,
    stage_layout_touched: DirtyBitmap,
    rollback_dirty: DirtyBitmap,
    pub(super) frames: DenseProjected<Frame>,
    pub(super) clip_cache: RwLock<EntityMap<(u64, Rect)>>,
    pub(super) clip_revision: u64,
    pub(super) scroll_anchors: DenseProjected<ContentAnchor>,
    keyboard_focus: Option<NodeId>,
    cold_editor_size: Option<(NodeId, Size)>,
    committed_keyboard_focus: Option<NodeId>,
    pub(super) links: DenseProjected<Frame>,
    pub(super) changed: DirtyBitmap,
    local_changed: DirtyBitmap,
    scroll_changed: DirtyBitmap,
    pub(super) anchors: AnchorIndex,
    pub(super) placement: DenseProjected<AnchorPlacement>,
    pub(super) fits: EntityMap<Fit>,
    pub(super) natural_sizes: EntityMap<NaturalSize>,
    measurements: EntityMap<Measurement>,
    pub(super) native_sizes: EntityMap<Size>,
    native_dirty: BTreeSet<NodeId>,
    pub(super) viewport: Option<WindowViewport>,
    pub(super) window: Rect,
    committed_window: Rect,
    text_revision: u64,
    pub(super) intrinsic_height: bool,
    pub(super) work: LayoutWork,
    pub(super) pending_boundaries: EntityMap<taffy::LayoutInput>,
    pub(super) deferred_resize: BTreeSet<NodeId>,
    pub(super) split_boundaries: bool,
    eager_boundaries: bool,
    #[cfg(feature = "layout-workers")]
    pub(super) parallel: bool,
    #[cfg(feature = "layout-workers")]
    pub(super) worker_journals: Vec<super::work::WorkerJournal>,
    pub(super) live_resize: bool,
    pub(super) resize_deadline: Option<Duration>,
    pub(super) resize_budget: usize,
    #[cfg(feature = "layout-workers")]
    pub(super) parallel_batches: usize,
}

impl LayoutKernel {
    #[doc(hidden)]
    #[cfg(feature = "layout-workers")]
    pub fn project_with_shaping(
        &mut self,
        tree: &Tree,
        delta: &TreeDelta,
        viewport: WindowViewport,
        text: &mut impl LayoutText,
    ) -> Vec<RuntimeOp> {
        self.project_with_text(tree, delta, viewport, text)
    }

    #[doc(hidden)]
    #[cfg(feature = "layout-workers")]
    pub fn set_parallel(&mut self, enabled: bool) {
        self.parallel = enabled;
    }

    #[doc(hidden)]
    #[cfg(feature = "layout-workers")]
    pub fn parallel(&self) -> bool {
        self.parallel
    }

    #[doc(hidden)]
    #[cfg(feature = "layout-workers")]
    pub fn parallel_batches(&self) -> usize {
        self.parallel_batches
    }

    #[doc(hidden)]
    #[cfg(feature = "layout-workers")]
    pub fn retained_node_count(&self) -> usize {
        self.meta.len()
    }

    #[doc(hidden)]
    #[cfg(feature = "layout-workers")]
    pub fn deferred_resize_count(&self) -> usize {
        self.deferred_resize.len()
    }

    #[doc(hidden)]
    #[cfg(feature = "layout-workers")]
    pub fn layout_overflow(&self, node: NodeId) -> Option<taffy::tree::ScrollableOverflow> {
        self.layouts.get(node).map(|layout| layout.scrollable_overflow_rect)
    }

    #[doc(hidden)]
    #[cfg(feature = "layout-workers")]
    pub fn resize_dirty(&self, node: NodeId) -> bool {
        self.meta.get(node).is_some_and(|meta| meta.flags.contains(LayoutFlags::DEFERRED_RESIZE_DIRTY))
    }

    #[doc(hidden)]
    #[cfg(feature = "layout-workers")]
    pub fn cached_layout_size(&self, node: NodeId) -> Option<Size> {
        self.layouts.get(node).map(|layout| Size::new(layout.size.width, layout.size.height))
    }

    #[doc(hidden)]
    pub fn live_resize(&self) -> bool {
        self.live_resize
    }

    #[cfg(feature = "layout-workers")]
    pub(super) fn reset_worker_scratch(&mut self, source: &Self) {
        self.window = source.window;
        self.epoch = source.epoch;
        self.layout_touched.clear();
        self.stage_layout_touched.clear();
        self.deferred_resize.clear();
        self.native_sizes.clear();
        self.fits.clear();
        self.work = LayoutWork::default();
    }

    #[cfg(feature = "layout-workers")]
    pub(super) fn layout_was_touched(&self, node: NodeId) -> bool {
        self.layout_touched.contains(&node)
    }

    /// Stage the viewport's geometry and return operations to reconcile the tree.
    ///
    /// Call `commit_stage` after accepting the result, or `rollback_stage` if the
    /// frame is discarded.
    pub fn project(&mut self, tree: &Tree, delta: &TreeDelta, viewport: WindowViewport, mut text: &mut impl TextMeasure) -> Vec<RuntimeOp> {
        if self.intrinsic_height {
            self.intrinsic_height = false;
            self.invalidate(tree, tree.root(), false);
        }
        self.project_with_text(tree, delta, viewport, &mut text)
    }

    /// Project at the supplied width with max-content vertical space.
    ///
    /// The viewport height still bounds clipping and overlays. Use a dedicated
    /// kernel for offscreen measurement so live constraints keep their caches.
    pub fn project_intrinsic_height(
        &mut self,
        tree: &Tree,
        delta: &TreeDelta,
        viewport: WindowViewport,
        mut text: &mut impl TextMeasure,
    ) -> Vec<RuntimeOp> {
        if !self.intrinsic_height {
            self.intrinsic_height = true;
            if self.viewport.is_some() {
                self.invalidate(tree, tree.root(), false);
            }
        }
        self.project_with_text(tree, delta, viewport, &mut text)
    }

    #[doc(hidden)]
    pub fn patch_retained_geometry(
        &mut self,
        tree: &Tree,
        delta: &TreeDelta,
        viewport: WindowViewport,
        text: &mut impl LayoutText,
    ) -> bool {
        use crate::tree::DirtyMask;
        let supported = !delta.dirty_mask().intersects(DirtyMask::STRUCTURE | DirtyMask::LAYOUT)
            && delta.paint_dirty.iter().all(|node| delta.paint_color.contains(&node) || delta.spatial_only.contains(&node))
            && delta.overlay_dirty.is_empty()
            && delta.editor_dirty.is_empty()
            && delta.semantics_dirty.is_empty();
        let keyboard_focus = tree.focus().filter(|&node| tree.node(node).is_some_and(|core| core.state.contains(State::FOCUS_VISIBLE)));
        if !supported
            || self.viewport != Some(viewport)
            || self.resize_budget != 0
            || !self.native_dirty.is_empty()
            || !self.rollback_dirty.is_empty()
            || !self.dirty_roots.is_empty()
            || self.text_revision != text.revision()
            || self.keyboard_focus != keyboard_focus
            || !self.can_patch_scroll_frames(tree, &delta.scroll_dirty)
        {
            return false;
        }
        self.changed.clear();
        self.local_changed.clear();
        self.scroll_changed.clear();
        if !delta.scroll_dirty.is_empty() {
            self.patch_scroll_frames(tree, &delta.scroll_dirty);
            Self::frame_changes(&self.frames, &mut self.changed, &mut self.local_changed, &mut self.scroll_changed);
            text.project(tree, delta, self);
            self.project_links(tree, text);
            Self::frame_changes(&self.links, &mut self.changed, &mut self.local_changed, &mut self.scroll_changed);
        }
        true
    }

    pub(crate) fn project_with_text(
        &mut self,
        tree: &Tree,
        delta: &TreeDelta,
        viewport: WindowViewport,
        text: &mut impl LayoutText,
    ) -> Vec<RuntimeOp> {
        self.frames.begin_stage();
        self.links.begin_stage();
        self.scroll_anchors.begin();
        self.placement.begin();
        self.changed.clear();
        self.local_changed.clear();
        self.scroll_changed.clear();
        self.split_boundaries = !self.eager_boundaries;

        let previous_viewport = self.viewport.replace(viewport.clone());
        let viewport_changed = previous_viewport.as_ref() != Some(&viewport);
        let extent = viewport.unobscured_size();
        let size_changed = previous_viewport.as_ref().is_none_or(|previous| previous.unobscured_size() != extent);
        let window = Rect::new(0.0, 0.0, extent.width, extent.height);
        if self.window != window {
            self.window = window;
            self.invalidate_clip_cache();
        }

        let cold_editor_size = self.cold_editor_size.take();
        let mut projection = std::mem::take(&mut self.projection_scratch);
        projection.viewport = viewport;
        projection.editor = EditorProjection {
            previous_size: tree.focus().and_then(|node| {
                cold_editor_size
                    .filter(|&(focus, _)| focus == node)
                    .map(|(_, size)| size)
                    .or_else(|| self.local_content(node).map(rect_size))
            }),
            reveal: tree.focus().is_some_and(|node| delta.editor_dirty.contains(&node)),
        };
        self.invalidate_inputs(tree, delta, previous_viewport.is_none(), text, &mut projection);
        if size_changed {
            self.invalidate(tree, tree.root(), false);
            for node in self.anchors.targets.keys().filter(|&node| isolated_anchor(tree, node)) {
                self.natural_sizes.remove(node);
                projection.queue_anchor(tree, node);
            }
        }
        if self.text_revision != text.revision() {
            self.text_revision = text.revision();
            for (node, core) in tree.nodes() {
                if matches!(core.kind, NodeKind::Text | NodeKind::TextInput) {
                    self.invalidate(tree, node, false);
                }
            }
        }
        for &node in &std::mem::take(&mut self.native_dirty) {
            self.invalidate(tree, node, false);
        }

        let mut updates = Vec::new();
        let computes = self.work.computes;
        self.next_epoch();
        self.relayout(tree, text, &mut projection);
        projection.layout_dirty.union_with(&self.layout_touched);
        projection.layout_dirty.union_with(&self.rollback_dirty);
        self.layout_touched.clear();
        self.rollback_dirty.clear();

        let mut roots = std::mem::take(&mut projection.root_bits);
        roots.union_with(&projection.layout_dirty);
        roots.union_with(&delta.scroll_dirty);
        roots.union_with(&delta.editor_dirty);
        roots.union_with(&delta.overlay_dirty);
        if viewport_changed
            || !delta.scroll_dirty.is_empty()
            || !delta.virtual_origins.is_empty()
            || !delta.overlay_dirty.is_empty()
            || !delta.editor_dirty.is_empty()
            || !projection.layout_dirty.is_empty()
            || self.resize_budget != 0
        {
            roots.extend(self.deferred_resize.iter().copied().filter(|&node| tree.is_live(node)));
        }
        roots.extend(delta.semantics_dirty.iter().filter(|&node| self.frames.contains_key(node) && !tree.is_live(node)));
        for node in tree.overlay_nodes() {
            if tree.overlay(node).is_some_and(|slot| slot.mount.is_some()) && self.frames.contains_key(node) != tree.is_shown(node) {
                roots.insert(node);
            }
        }
        let mut ordered = std::mem::take(&mut projection.ordered_roots);
        ordered.extend(roots.iter());
        roots.clear();
        projection.root_bits = roots;
        ordered.sort_unstable_by_key(|&node| (self.meta.get(node).map_or(u16::MAX, |meta| meta.depth), node));
        for node in ordered.drain(..) {
            if isolated_anchor(tree, node) {
                projection.refresh_anchors.insert(node);
                projection.queue_anchor(tree, node);
            } else if !projection.visited.contains(&node) && !projection.waits_for_parent(self, tree, node) {
                self.collect_frames(tree, text, node, &mut projection);
            }
        }
        projection.ordered_roots = ordered;
        self.finish_subtrees(tree, text, &mut projection);
        let recomputed = self.work.computes != computes;
        for node in delta.overlay_dirty.iter() {
            if tree.overlay(node).is_some_and(|slot| slot.target.is_some()) {
                projection.queue_anchor(tree, node);
            }
        }
        for node in delta.layout_dirty.iter().filter(|&node| tree.text(node).is_some()) {
            self.queue_anchor_watchers(tree, node, &mut projection);
        }
        if viewport_changed
            || recomputed
            || !delta.editor_dirty.is_empty()
            || !delta.semantics_dirty.is_empty()
            || !delta.scroll_dirty.is_empty()
        {
            for node in self.anchors.targets.keys() {
                if viewport_changed
                    || tree
                        .overlay(node)
                        .and_then(|slot| slot.target)
                        .is_some_and(|(target, _)| matches!(target, AnchorTarget::EditorCaret(_) | AnchorTarget::TextSelection(_)))
                {
                    projection.queue_anchor(tree, node);
                }
            }
        }
        let keyboard_focus = tree.focus().filter(|&node| tree.node(node).is_some_and(|core| core.state.contains(State::FOCUS_VISIBLE)));
        if keyboard_focus != self.keyboard_focus {
            self.keyboard_focus = keyboard_focus;
            if let Some(focus) = keyboard_focus {
                self.reveal_focus(tree, text, focus, &mut projection);
            }
        }
        self.place_anchors(tree, text, &mut projection, &mut updates);
        self.layout_touched.clear();
        self.report_scroll(tree, &projection.scroll, &mut updates);
        self.record_scroll_anchors(tree, &projection.scroll);
        projection.clear();
        self.projection_scratch = projection;

        Self::frame_changes(&self.frames, &mut self.changed, &mut self.local_changed, &mut self.scroll_changed);
        text.project(tree, delta, self);
        self.project_links(tree, text);
        Self::frame_changes(&self.links, &mut self.changed, &mut self.local_changed, &mut self.scroll_changed);
        updates
    }

    pub fn commit_stage(&mut self) {
        self.frames.commit();
        self.scroll_anchors.commit();
        self.committed_keyboard_focus = self.keyboard_focus;
        self.committed_window = self.window;
        self.links.commit();
        self.placement.commit();
        self.stage_layout_touched.clear();
    }

    #[doc(hidden)]
    pub fn geometry_is_staged(&self) -> bool {
        self.frames.is_recording() || self.links.is_recording()
    }

    #[doc(hidden)]
    pub fn publish_geometry(&self, tree: &mut Tree) {
        for node in self.frames.undo_keys().chain(self.links.undo_keys()) {
            tree.publish_node_geometry(node, self.accepted_node_geometry(node));
        }
    }

    pub fn rollback_stage(&mut self) {
        self.rollback_dirty.extend(self.frames.undo_keys());
        self.rollback_dirty.extend(self.placement.undo_keys());
        self.frames.rollback();
        self.scroll_anchors.rollback();
        self.keyboard_focus = self.committed_keyboard_focus;
        self.window = self.committed_window;
        self.links.rollback();
        self.placement.rollback();
        self.changed.clear();
        self.local_changed.clear();
        self.scroll_changed.clear();
        self.invalidate_clip_cache();
        // The authored tree is already current. Reproject the warm geometry that
        // was calculated against it, including changes beyond the authored delta.
        self.rollback_dirty.union_with(&self.stage_layout_touched);
        self.stage_layout_touched.clear();
    }

    pub fn work(&self) -> LayoutWork {
        self.work
    }

    pub fn set_native_measure(&mut self, node: NodeId, size: Size) {
        if size.width.is_finite()
            && size.height.is_finite()
            && size.width >= 0.0
            && size.height >= 0.0
            && self.meta.contains_key(node)
            && self.native_sizes.insert(node, size) != Some(size)
        {
            self.native_dirty.insert(node);
        }
    }

    pub fn changed(&self) -> &DirtyBitmap {
        &self.changed
    }

    pub fn local_changed(&self) -> &DirtyBitmap {
        &self.local_changed
    }

    pub fn scroll_changed(&self) -> &DirtyBitmap {
        &self.scroll_changed
    }
}

#[derive(Default)]
pub(super) struct Projection {
    pub(super) viewport: WindowViewport,
    pub(super) editor: EditorProjection,
    pub(super) focus_reveals: SmallVec<[(NodeId, Vec2); 4]>,
    pub(super) scroll: DirtyBitmap,
    pub(super) anchors: BTreeSet<(usize, NodeId)>,
    pub(super) placed: DirtyBitmap,
    pub(super) refresh_anchors: DirtyBitmap,
    pub(super) layout_dirty: DirtyBitmap,
    pub(super) visited: DirtyBitmap,
    pub(super) subtrees: Vec<SubtreeWork>,
    pub(super) awaiting_subtrees: DirtyBitmap,
    pub(super) active_subtrees: Vec<SubtreeWork>,
    pub(super) frame_walk: SmallVec<[(NodeId, Option<super::viewport::FrameContext>); 16]>,
    root_bits: DirtyBitmap,
    ordered_roots: SmallVec<[NodeId; 16]>,
}

impl Projection {
    fn clear(&mut self) {
        self.focus_reveals.clear();
        self.scroll.clear();
        self.anchors.clear();
        self.placed.clear();
        self.refresh_anchors.clear();
        self.layout_dirty.clear();
        self.visited.clear();
        debug_assert!(self.subtrees.is_empty() && self.awaiting_subtrees.is_empty());
    }

    fn waits_for_parent(&self, layout: &LayoutKernel, tree: &Tree, node: NodeId) -> bool {
        if self.awaiting_subtrees.is_empty() && layout.deferred_resize.is_empty() {
            return false;
        }
        std::iter::successors(tree.physical_parent(node), |&parent| tree.physical_parent(parent))
            .any(|parent| self.awaiting_subtrees.contains(&parent) || layout.deferred_resize.contains(&parent))
    }
}

fn physical_depth(tree: &Tree, node: NodeId) -> usize {
    std::iter::successors(tree.physical_parent(node), |&parent| tree.physical_parent(parent)).count()
}
