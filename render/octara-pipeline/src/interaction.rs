//! Native hit testing over the retained arena and completed GPU geometry.

mod motion;
mod planes;

use crate::{layout::LayoutKernel, text::TextEngine};
use motion::LayoutMotions;
use octara_core::model::geometry::{Point, Rect, Vec2};
use octara_core::tree::{NodeFlags, NodeId, Tree, TreeDelta};
use octara_render::abi::{WORLD_CLIPPED_OUT, WORLD_VISIBLE, WorldSpatial};
use std::time::Duration;

#[derive(Default)]
pub(crate) struct InteractionGeometry {
    layout_motion: LayoutMotions,
}

impl InteractionGeometry {
    pub(crate) fn project(&mut self, tree: &Tree, _: &TreeDelta, layout: &LayoutKernel, time: Option<f64>) -> Option<Duration> {
        self.layout_motion.project(tree, layout, time)
    }

    pub(crate) fn commit(&mut self) {
        self.layout_motion.commit();
    }

    pub(crate) fn rollback(&mut self) {
        self.layout_motion.rollback();
    }

    pub(crate) fn projection<'a>(&'a self, tree: &'a Tree, layout: &'a LayoutKernel, now: f64) -> InputProjection<'a> {
        InputProjection { tree, layout, motion: &self.layout_motion, now, staged: layout.geometry_is_staged() }
    }

    pub(crate) fn sample_flip(&self, node: NodeId, bounds: Rect, now: f64) -> Option<octara_core::model::motion::FlipSample> {
        self.layout_motion.get(node)?.sample(bounds, now)
    }

    pub(crate) fn hit_in_world(
        &self,
        layout: &LayoutKernel,
        tree: &Tree,
        text: &TextEngine,
        pos: Point,
        world: &[WorldSpatial],
    ) -> Option<NodeId> {
        tree.paint_subtree_rev(tree.root()).find(|&node| {
            let Some(state) = tree.node_spatial_id(node).and_then(|index| world.get(index as usize)) else { return false };
            if state.flags & (WORLD_VISIBLE | WORLD_CLIPPED_OUT) != WORLD_VISIBLE {
                return false;
            }
            let [left, top, right, bottom] = state.world_clip;
            if !Rect::new(left, top, right - left, bottom - top).contains_rounded(pos, state.clip_radii) {
                return false;
            }
            let [sx, sy] = state.world_scale;
            if sx == 0.0 || sy == 0.0 {
                return false;
            }
            let [x, y] = state.world_origin;
            let Some(bounds) = layout.bounds(node) else { return false };
            let source = Point::new(bounds.x + (pos.x - x) / sx, bounds.y + (pos.y - y) / sy);
            bounds.contains(source) && receives_pointer(tree, node) && contains_node(tree, layout, text, node, bounds, source)
        })
    }
}

pub(crate) struct InputProjection<'a> {
    tree: &'a Tree,
    layout: &'a LayoutKernel,
    motion: &'a LayoutMotions,
    now: f64,
    staged: bool,
}

impl InputProjection<'_> {
    pub(crate) fn affects_bounds(&self, node: NodeId) -> bool {
        self.has_transforms() && std::iter::successors(Some(node), |&at| self.tree.physical_parent(at)).any(|at| self.has_layers(at))
    }

    fn bounds(&self, node: NodeId) -> Option<Rect> {
        if self.staged { self.layout.bounds(node) } else { self.tree.node_bounds(node) }
    }

    fn has_transforms(&self) -> bool {
        self.tree.has_plane_transforms() || !self.motion.is_empty()
    }

    #[cfg(feature = "a11y")]
    pub(crate) fn projected_nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.tree.subtree(self.tree.root()).filter(|&node| self.affects_bounds(node))
    }

    pub(crate) fn offset(&self, node: NodeId) -> Vec2 {
        self.tree
            .scroll(node)
            .and_then(|slot| slot.track)
            .map_or_else(|| self.layout.visual_scroll_offset(node), |track| track.track.sample(self.now.min(track.horizon_time)).0)
    }

    pub(crate) fn scroll_shift(&self, node: NodeId) -> Vec2 {
        std::iter::successors(self.layout.scroll_ancestor(node), |&parent| self.layout.scroll_ancestor(parent)).fold(
            Vec2::default(),
            |shift, parent| {
                let offset = self.offset(parent);
                Vec2::new(shift.x - offset.x, shift.y - offset.y)
            },
        )
    }

    fn scroll_displacement(&self, node: NodeId) -> Vec2 {
        if std::iter::successors(self.layout.scroll_ancestor(node), |&parent| self.layout.scroll_ancestor(parent))
            .all(|parent| self.tree.scroll(parent).is_none_or(|slot| slot.track.is_none()))
        {
            return Vec2::default();
        }
        let layout = self.layout.scroll_translation(node);
        let sampled = self.scroll_shift(node);
        Vec2::new(sampled.x - layout.x, self.layout.scroll_aligned_y(sampled.y) - layout.y)
    }

    fn scroll_source(&self, node: NodeId, pos: Point) -> Point {
        let offset = self.scroll_displacement(node);
        Point::new(pos.x - offset.x, pos.y - offset.y)
    }

    fn scroll_rect(&self, node: NodeId, rect: Rect) -> Rect {
        let offset = self.scroll_displacement(node);
        Rect::new(rect.x + offset.x, rect.y + offset.y, rect.w, rect.h)
    }

    pub(crate) fn source_point(&self, node: NodeId, pos: Point) -> Option<Point> {
        let point = self.unproject(&self.layers(node), pos, false)?;
        Some(self.scroll_source(node, point))
    }

    pub(crate) fn visible_source_point(&self, node: NodeId, pos: Point) -> Option<Point> {
        let point = self.unproject(&self.layers(node), pos, true)?;
        Some(self.scroll_source(node, point))
    }

    pub(crate) fn scrollbar_point(&self, _: &Tree, node: NodeId, pos: Point) -> Option<Point> {
        let layers = self.layers(node);
        let source = self.unproject(&layers, pos, true)?;
        (self.source_clips_contain(layers.last(), &layers, node, source) && self.child_clip_contains(node, source))
            .then(|| self.scroll_source(node, source))
    }

    pub(crate) fn hit(&self, tree: &Tree, text: &TextEngine, pos: Point) -> Option<NodeId> {
        if !self.layout.viewport_bounds().contains(pos) {
            return None;
        }
        let transformed = self.has_transforms();
        tree.paint_subtree_rev(tree.root()).find(|&node| {
            let Some(bounds) = self.bounds(node) else { return false };
            if !transformed {
                let point = self.scroll_source(node, pos);
                return bounds.contains(point)
                    && receives_pointer(tree, node)
                    && contains_node(tree, self.layout, text, node, bounds, point)
                    && self.source_clips_contain(None, &[], node, pos);
            }
            let layers = self.layers(node);
            let Some(source) = self.unproject(&layers, pos, true) else { return false };
            let point = self.scroll_source(node, source);
            bounds.contains(point)
                && receives_pointer(tree, node)
                && contains_node(tree, self.layout, text, node, bounds, point)
                && self.source_clips_contain(layers.last(), &layers, node, source)
        })
    }
}

pub(crate) fn receives_pointer(tree: &Tree, node: NodeId) -> bool {
    node != tree.overlay_root()
        && tree.node(node).is_some_and(|core| !core.flags.contains(NodeFlags::POINTER_EVENTS_NONE))
        && tree.is_shown(node)
        && !tree.is_inert(node)
}

pub(crate) fn contains_node(tree: &Tree, layout: &LayoutKernel, text: &TextEngine, node: NodeId, bounds: Rect, point: Point) -> bool {
    if tree.link(node).is_some() {
        text.link_contains(node, layout, point)
    } else {
        bounds.contains_rounded(point, tree.visual(node).radius)
    }
}
