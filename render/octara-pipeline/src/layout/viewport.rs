//! Projected frame geometry, clipping, and scroll state.

mod queries;

use super::anchor::{AnchorPlacement, isolated_anchor};
use super::compute::effective_style;
use super::kernel::{LayoutFlags, LayoutKernel, Projection};
use super::slots::PaintSpace;
use super::text::LayoutText;
use super::work::{SubtreeInput, SubtreeWork};
use crate::projected::DenseProjected;
use octara_model::geometry::{Edges, LayoutBox, Point, Rect, Size, Vec2};
use octara_model::scroll::ScrollActivity;
use octara_model::style::{Contain, Display};
use octara_runtime::engine::ScrollRange;
use octara_tree::{DirtyBitmap, NodeFlags, NodeId, RuntimeOp, ScrollUpdate, Tree};
use smallvec::SmallVec;
use taffy::{CoreStyle, MaybeResolve, ResolveOrZero};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Frame {
    layout: LayoutBox,
    bounds: Rect,
    paint_space: PaintSpace,
    scroll_parent: Option<NodeId>,
    clip_parent: Option<NodeId>,
    nearest_rounded_clip: Option<NodeId>,
    pub(super) rounded_clip: bool,
    pub(super) local_client: Rect,
    local_content: Rect,
    pub(super) clip_axes: [bool; 2],
    scroll: Option<ScrollRange>,
    offset: Vec2,
    overscroll: Vec2,
    scroll_clamped: bool,
}

#[cfg(feature = "paint")]
pub(crate) struct PaintChange {
    pub local: bool,
    pub scroll: bool,
    pub placement_changed: bool,
    pub placement: Option<Vec2>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct ContentAnchor {
    child: NodeId,
    y: f32,
}

impl Frame {
    #[cfg(feature = "paint")]
    fn scene_bounds(self) -> Rect {
        self.paint_space.origin().map_or(self.bounds, |origin| Rect::new(origin.x, origin.y, self.bounds.w, self.bounds.h))
    }

    fn visual_scroll_offset(self) -> Vec2 {
        Vec2::new(self.offset.x + self.overscroll.x, self.offset.y + self.overscroll.y)
    }

    fn anchor_bounds(self) -> (Rect, Rect, Option<NodeId>) {
        (self.bounds, self.local_content, self.scroll_parent)
    }

    fn child_context(self, node: NodeId, overlay_root: bool) -> FrameContext {
        FrameContext {
            origin: Point::new(self.bounds.x, self.bounds.y),
            paint_origin: self.paint_space.origin(),
            scroll_parent: if self.scroll.is_some() { Some(node) } else { self.scroll_parent },
            clip_parent: if overlay_root {
                None
            } else if self.clip_axes != [false; 2] {
                Some(node)
            } else {
                self.clip_parent
            },
            nearest_rounded_clip: if overlay_root {
                None
            } else if self.rounded_clip {
                Some(node)
            } else {
                self.nearest_rounded_clip
            },
        }
    }
}

impl LayoutKernel {
    pub(super) fn walk_frames(&mut self, tree: &Tree, text: &mut impl LayoutText, root: NodeId, projection: &mut Projection) {
        self.collect_frames(tree, text, root, projection);
        self.finish_subtrees(tree, text, projection);
    }

    pub(super) fn collect_frames(&mut self, tree: &Tree, text: &mut impl LayoutText, root: NodeId, projection: &mut Projection) {
        let parent = if root == tree.root() {
            Some(FrameContext::default())
        } else {
            tree.physical_parent(root).and_then(|node| {
                let frame = self.frames.get(node)?;
                Some(frame.child_context(node, node == tree.overlay_root()))
            })
        };
        let mut remaining: SmallVec<[_; 16]> = [(root, parent)].into_iter().collect();
        while let Some((node, parent)) = remaining.pop() {
            projection.visited.insert(node);
            let overlay = tree.overlay(node);
            let anchor = overlay.and_then(|overlay| overlay.target);
            let visible = tree.is_live(node)
                && tree.layout_style_ref(node).display != Display::None
                && overlay.is_none_or(|overlay| overlay.mount.is_none() || tree.is_shown(node))
                && anchor.is_none_or(|(target, _)| {
                    target.node().is_none_or(|target| tree.is_shown(target))
                        && self.placement.get(node) != Some(&AnchorPlacement::Suppressed)
                });
            if let Some(parent) = parent.filter(|_| visible)
                && let Some(input) = self
                    .pending_boundaries
                    .get(&node)
                    .copied()
                    .map(SubtreeInput::Boundary)
                    .or_else(|| self.slot_work(tree, node).map(SubtreeInput::Slot))
            {
                if self.defer_resize_node(tree, node, parent, input) {
                    continue;
                }
                if projection.awaiting_subtrees.insert(node) {
                    projection.subtrees.push(SubtreeWork { node, input });
                }
                continue;
            }
            self.work.frames += 1;
            if !tree.is_live(node) && self.pending_boundaries.remove(&node).is_some() {
                self.caches.remove(node);
            }
            if tree.is_parked(node) {
                self.deferred_resize.remove(&node);
            } else {
                self.clear_deferred_resize(node);
            }
            let previous = self.frames.get(node).copied();
            let next = parent
                .zip(self.layouts.get(node))
                .filter(|_| visible)
                .map(|(parent, layout)| self.frame(tree, text, node, layout, parent, projection));
            self.set_frame(tree, node, next, projection);
            if next.is_some_and(|frame| frame.scroll.is_some()) {
                projection.scroll.insert(node);
            }
            if tree.text(node).is_some() || (next.is_none() && previous.is_none()) {
                continue;
            }
            let child_context = |frame: Frame| frame.child_context(node, node == tree.overlay_root());
            let child = next.map(child_context);
            let context_changed = previous.map(child_context) != child;
            let virtual_constraints_changed = self.virtual_constraints_changed(tree, node, previous, next);
            if virtual_constraints_changed && self.live_resize {
                self.mark_parked_slots(tree, node);
            }
            for &child_node in tree.children(node).iter().rev() {
                if isolated_anchor(tree, child_node) {
                    if context_changed {
                        projection.queue_anchor(tree, child_node);
                    }
                    continue;
                }
                if context_changed
                    || child.is_some()
                        && (self.meta.get(child_node).is_some_and(|meta| meta.layout_epoch == self.epoch)
                            || projection.layout_dirty.contains(&child_node)
                            || (virtual_constraints_changed && tree.slot_origin(child_node).is_some()))
                {
                    remaining.push((child_node, child));
                }
            }
        }
    }

    fn defer_resize_node(&mut self, tree: &Tree, node: NodeId, parent: FrameContext, input: SubtreeInput) -> bool {
        let deferred = self.deferred_resize.contains(&node);
        if !(self.live_resize || deferred) || !self.resize_offscreen(tree, node, parent, input) {
            return false;
        }
        if self.resize_budget != 0 {
            self.resize_budget -= 1;
            return false;
        }
        self.deferred_resize.insert(node);
        self.meta[node].flags.insert(LayoutFlags::DEFERRED_RESIZE_DIRTY);
        true
    }

    fn resize_offscreen(&self, tree: &Tree, node: NodeId, parent: FrameContext, input: SubtreeInput) -> bool {
        use octara_model::style::{Overflow, Shadows};

        let visual = tree.visual(node);
        if visual.ring.is_some()
            || visual.shadow != Shadows::None
            || self.hoisted_by.contains_key(node)
            || self.frames.get(node).is_some_and(|old| old.clip_axes != [true; 2] || old.clip_parent != parent.clip_parent)
            || tree.focus().into_iter().chain(self.anchors.watchers.keys()).any(|target| tree.is_within(target, node))
            || std::iter::successors(Some(node), |&at| tree.physical_parent(at)).any(|at| {
                let visual = tree.visual(at);
                visual.transform.is_some()
                    || visual.translation.is_some()
                    || visual.motion.layout != octara_model::motion::Curve::Instant
                    || tree.scroll(at).is_some_and(|scroll| scroll.track.is_some())
            })
        {
            return false;
        }
        let band = self.clip_through(parent.clip_parent).unwrap_or(self.window);
        if band.is_empty() {
            return true;
        }
        let band = Rect::new(band.x - band.w * 0.25, band.y - band.h * 0.25, band.w * 1.5, band.h * 1.5);
        // Until reconciliation, the previous frames can still be painted. Keep
        // them current if their previous position intersects the viewport.
        if self.bounds(node).is_some_and(|bounds| !bounds.intersect(&band).is_empty()) {
            return false;
        }
        let shift = self.translation_from(parent.scroll_parent);
        match input {
            SubtreeInput::Slot(constraints) => self.slot_location(tree, node).is_some_and(|location| {
                let x = parent.origin.x + location.x + shift.x;
                let y = parent.origin.y + location.y + shift.y;
                // A slot caps its own paint overflow. A trailing slot can never
                // intersect the band even if its new intrinsic size grows.
                if x >= band.right() || y >= band.bottom() {
                    return true;
                }
                if (x >= band.x && y >= band.y) || tree.virtual_extent(node).is_some() {
                    return false;
                }
                let style = effective_style(tree, node, &self.fits, self.window);
                if style.aspect_ratio().is_some() {
                    return false;
                }
                let basis = taffy::Size { width: Some(constraints.client_size.width), height: Some(constraints.client_size.height) };
                let preferred = style.size().maybe_resolve(basis, |_, _| 0.0);
                let maximum = style.max_size().maybe_resolve(basis, |_, _| 0.0);
                let minimum = style.min_size().maybe_resolve(basis, |_, _| 0.0);
                let padding = style.padding().resolve_or_zero(basis.width, |_, _| 0.0);
                let border = style.border().resolve_or_zero(basis.width, |_, _| 0.0);
                let non_content = (padding + border).sum_axes();
                let upper_bound = |preferred: Option<f32>, max: Option<f32>, min: Option<f32>, edge: f32| {
                    max.or(preferred).map(|bound| bound.max(min.unwrap_or_default()).max(edge))
                };
                upper_bound(preferred.width, maximum.width, minimum.width, non_content.width).is_some_and(|w| x + w <= band.x)
                    || upper_bound(preferred.height, maximum.height, minimum.height, non_content.height).is_some_and(|h| y + h <= band.y)
            }),
            SubtreeInput::Boundary(_) => {
                let style = tree.layout_style_ref(node);
                let clipped = style.contain.contains(Contain::PAINT)
                    || (style.overflow_x != Overflow::Visible && style.overflow_y != Overflow::Visible);
                clipped
                    && self.layouts.get(node).is_some_and(|layout| {
                        let bounds = Rect::new(
                            parent.origin.x + layout.location.x + shift.x,
                            parent.origin.y + layout.location.y + shift.y,
                            layout.size.width,
                            layout.size.height,
                        );
                        bounds.intersect(&band).is_empty()
                    })
            }
        }
    }

    pub(super) fn set_frame(&mut self, tree: &Tree, node: NodeId, next: Option<Frame>, projection: &mut Projection) {
        let previous = self.frames.get(node).copied();
        if self.frames.set(node, next) {
            self.invalidate_clip_cache();
            if previous.map(Frame::anchor_bounds) != next.map(Frame::anchor_bounds) {
                self.queue_anchor_watchers(tree, node, projection);
            }
            if previous.map_or_else(Vec2::default, Frame::visual_scroll_offset)
                != next.map_or_else(Vec2::default, Frame::visual_scroll_offset)
            {
                for target in self.anchors.watchers.keys() {
                    if self.scroll_parents(target).any(|parent| parent == node) {
                        self.queue_anchor_watchers(tree, target, projection);
                    }
                }
            }
        }
        if next.is_none_or(|frame| frame.scroll.is_none()) {
            self.scroll_anchors.set(node, None);
        }
    }

    fn frame(
        &self,
        tree: &Tree,
        text: &mut impl LayoutText,
        node: NodeId,
        result: &taffy::Layout,
        parent: FrameContext,
        projection: &Projection,
    ) -> Frame {
        let FrameContext { origin, .. } = parent;
        let containing_block = self.hoisted_by.get(node).copied();
        let FrameContext { origin: position_origin, paint_origin, scroll_parent, clip_parent, nearest_rounded_clip } = containing_block
            .and_then(|owner| self.frames.get(owner).map(|frame| frame.child_context(owner, owner == tree.overlay_root())))
            .unwrap_or(parent);
        let position = match self.placement.get(node) {
            Some(AnchorPlacement::Placed(placed)) if tree.overlay(node).is_some_and(|slot| slot.target.is_some()) => Some(*placed),
            _ => None,
        };
        let virtual_location = self.slot_location(tree, node);
        let location = virtual_location.unwrap_or_else(|| Point::new(result.location.x, result.location.y));
        let (x, y) = position.map_or_else(
            || (position_origin.x + location.x, position_origin.y + location.y),
            |placed| {
                let scroll = self.translation_from(scroll_parent);
                (placed.x - scroll.x, placed.y - scroll.y)
            },
        );
        let bounds = Rect::new(x, y, result.size.width, result.size.height);
        // Accumulate slot-local origins directly so moving a slot cannot round away a descendant's local position.
        let paint_position = |origin: Point| {
            if position.is_some() {
                Point::new(origin.x + (x - position_origin.x), origin.y + (y - position_origin.y))
            } else {
                Point::new(origin.x + location.x, origin.y + location.y)
            }
        };
        let paint_space = if virtual_location.is_some() {
            let origin = paint_position(paint_origin.unwrap_or(position_origin));
            PaintSpace::Slot(Vec2::new(origin.x, origin.y))
        } else {
            paint_origin.map_or(PaintSpace::Window, |origin| PaintSpace::InSlot(paint_position(origin)))
        };
        let border = edges(result.border);
        let padding = edges(result.padding);
        let client_edges =
            Edges { right: border.right + result.scrollbar_size.width, bottom: border.bottom + result.scrollbar_size.height, ..border };
        let local_client = inner(Rect::new(0.0, 0.0, bounds.w, bounds.h), client_edges);
        let local_content = inner(local_client, padding);
        let overflow = effective_style(tree, node, &self.fits, self.window).overflow();
        let paint_contained = virtual_location.is_some() || tree.layout_style_ref(node).contain.contains(Contain::PAINT);
        let clip_axes =
            [paint_contained || overflow.x != taffy::Overflow::Visible, paint_contained || overflow.y != taffy::Overflow::Visible];
        let mut max = Vec2::new(
            if overflow.x == taffy::Overflow::Scroll { (result.scrollable_overflow_rect.right - local_client.w).max(0.0) } else { 0.0 },
            if overflow.y == taffy::Overflow::Scroll { (result.scrollable_overflow_rect.bottom - local_client.h).max(0.0) } else { 0.0 },
        );
        let slot = tree.scroll(node);
        if tree.editor(node).is_some_and(|editor| editor.multiline) {
            max.y = max.y.max(text.editor_scroll_range(tree, node, local_content.w, local_content.h));
        }
        let scroll = slot.map(|slot| {
            let axes = slot.policy.axes;
            ScrollRange { max: Vec2::new(if axes.allows_x() { max.x } else { 0.0 }, if axes.allows_y() { max.y } else { 0.0 }) }
        });
        let (offset, scroll_clamped) = slot.zip(scroll).map_or_else(Default::default, |(slot, range)| {
            let target = if let Some((_, requested)) = slot.requested {
                requested
            } else if slot.track.is_some() || matches!(slot.activity, ScrollActivity::ThumbDrag { .. }) {
                slot.offset
            } else if slot.activity != ScrollActivity::DirectDrag && follows_tail(tree, node) {
                Vec2::new(slot.offset.x, range.max.y)
            } else if tree.focus() == Some(node)
                && (projection.editor.reveal || projection.editor.previous_size != Some(rect_size(local_content)))
                && let Some(caret) = text.editor_caret(tree, node, local_content.w)
            {
                Vec2::new(slot.offset.x, ScrollRange::reveal_axis(slot.offset.y, local_content.h, caret.y, caret.bottom()))
            } else if let Some(focus) = projection.focus_reveals.iter().find_map(|&(port, offset)| (port == node).then_some(offset)) {
                focus
            } else if let Some(delta) = self.scroll_anchor_delta(tree, node) {
                Vec2::new(slot.offset.x, slot.offset.y + delta)
            } else {
                slot.offset
            };
            let offset = range.clamp(target);
            (offset, offset != target)
        });
        let rect = if position.is_some() || position_origin != origin {
            Rect::new(x - origin.x, y - origin.y, bounds.w, bounds.h)
        } else {
            Rect::new(location.x, location.y, bounds.w, bounds.h)
        };
        Frame {
            layout: LayoutBox { rect, padding, border },
            bounds,
            paint_space,
            scroll_parent,
            clip_parent,
            nearest_rounded_clip,
            rounded_clip: rounded_clip(tree, node, clip_axes),
            local_client,
            local_content,
            clip_axes,
            scroll,
            offset,
            overscroll: slot.map_or_else(Vec2::default, |slot| slot.overscroll),
            scroll_clamped,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct EditorProjection {
    pub(super) previous_size: Option<Size>,
    pub(super) reveal: bool,
}

#[derive(Clone, Copy, Default, PartialEq)]
struct FrameContext {
    origin: Point,
    paint_origin: Option<Point>,
    scroll_parent: Option<NodeId>,
    clip_parent: Option<NodeId>,
    nearest_rounded_clip: Option<NodeId>,
}

fn follows_tail(tree: &Tree, node: NodeId) -> bool {
    tree.scroll(node).is_some_and(|slot| slot.follow_tail_active)
}

fn anchor_child(tree: &Tree, node: NodeId) -> bool {
    tree.is_live(node)
        && tree.node(node).is_some_and(|core| !core.flags.contains(NodeFlags::HIDDEN))
        && tree.layout_style_ref(node).display != Display::None
        && tree.overlay(node).is_none_or(|overlay| overlay.target.is_none())
}

pub(super) fn rect_size(rect: Rect) -> Size {
    Size::new(rect.w, rect.h)
}

fn edges(rect: taffy::Rect<f32>) -> Edges {
    Edges { top: rect.top, right: rect.right, bottom: rect.bottom, left: rect.left }
}

fn inner(rect: Rect, edges: Edges) -> Rect {
    Rect::new(
        rect.x + edges.left,
        rect.y + edges.top,
        (rect.w - edges.left - edges.right).max(0.0),
        (rect.h - edges.top - edges.bottom).max(0.0),
    )
}

fn translated(rect: Rect, offset: Vec2) -> Rect {
    Rect::new(rect.x + offset.x, rect.y + offset.y, rect.w, rect.h)
}

pub(super) fn rounded_clip(tree: &Tree, node: NodeId, axes: [bool; 2]) -> bool {
    axes == [true; 2] && tree.visual(node).radius.into_iter().any(|radius| radius > 0.0)
}

fn clip_axes(clip: Rect, client: Rect, x: bool, y: bool) -> Rect {
    clip.intersect(&Rect::new(
        if x { client.x } else { clip.x },
        if y { client.y } else { clip.y },
        if x { client.w } else { clip.w },
        if y { client.h } else { clip.h },
    ))
}
