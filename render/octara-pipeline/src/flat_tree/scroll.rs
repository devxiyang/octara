//! Logical scroll trajectories used by semantic input before a GPU frame is available.

use crate::layout::LayoutKernel;
use octara_model::geometry::{Point, Rect, Vec2};
use octara_model::scroll::ActiveScrollTrack;
use octara_tree::{NodeId, Tree};

pub(super) type Trajectories = Vec<(NodeId, ActiveScrollTrack)>;

pub(super) fn trajectories(tree: &Tree) -> impl Iterator<Item = (NodeId, ActiveScrollTrack)> + '_ {
    tree.scroll_nodes().filter_map(|node| Some((node, tree.scroll(node)?.track?)))
}

pub(super) struct LogicalScroll<'a> {
    pub(super) layout: &'a LayoutKernel,
    pub(super) tracks: &'a Trajectories,
    pub(super) now: f64,
}

impl LogicalScroll<'_> {
    pub(super) fn offset(&self, node: NodeId) -> Vec2 {
        self.tracks
            .iter()
            .find(|(track_node, _)| *track_node == node)
            .map_or_else(|| self.layout.visual_scroll_offset(node), |(_, track)| track.track.sample(self.now.min(track.horizon_time)).0)
    }

    pub(super) fn shift(&self, node: NodeId) -> Vec2 {
        if self.tracks.is_empty() {
            return self.layout.scroll_translation(node);
        }
        std::iter::successors(self.layout.scroll_ancestor(node), |&parent| self.layout.scroll_ancestor(parent)).fold(
            Vec2::default(),
            |shift, parent| {
                let offset = self.offset(parent);
                Vec2::new(shift.x - offset.x, shift.y - offset.y)
            },
        )
    }

    fn displacement(&self, node: NodeId) -> Vec2 {
        if self.tracks.is_empty() {
            return Vec2::default();
        }
        let layout = self.layout.scroll_translation(node);
        let sampled = self.shift(node);
        Vec2::new(sampled.x - layout.x, self.layout.scroll_aligned_y(sampled.y) - layout.y)
    }

    pub(super) fn source_point(&self, node: NodeId, pos: Point) -> Point {
        let offset = self.displacement(node);
        Point::new(pos.x - offset.x, pos.y - offset.y)
    }

    pub(super) fn translated(&self, node: NodeId, rect: Rect) -> Rect {
        let offset = self.displacement(node);
        Rect::new(rect.x + offset.x, rect.y + offset.y, rect.w, rect.h)
    }
}
