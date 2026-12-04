//! Authored layout motion and pointer eligibility for sampled geometry.

mod motion;

use motion::LayoutMotions;
pub(crate) use motion::{MatchSample, PresentedGeometry};
use octara_core::model::geometry::Rect;
use octara_core::model::motion::FlipSample;
use octara_core::runtime::layout::LayoutKernel;
use octara_core::tree::{NodeFlags, NodeId, Tree, TreeDelta};
use std::time::Duration;

#[derive(Default)]
pub(crate) struct InteractionGeometry {
    layout_motion: LayoutMotions,
}

impl InteractionGeometry {
    pub(crate) fn project(
        &mut self,
        tree: &Tree,
        layout: &LayoutKernel,
        delta: &TreeDelta,
        time: Option<f64>,
        presented: impl Fn(NodeId) -> Option<PresentedGeometry>,
    ) -> Option<Duration> {
        self.layout_motion.project(tree, layout, delta, time, presented)
    }

    pub(crate) fn commit(&mut self) {
        self.layout_motion.commit();
    }

    pub(crate) fn rollback(&mut self) {
        self.layout_motion.rollback();
    }

    pub(crate) fn sample_motion(&self, node: NodeId, bounds: Rect, now: f64) -> (Option<FlipSample>, Option<MatchSample>) {
        self.layout_motion.get(node).map_or((None, None), |motion| (motion.sample(bounds, now), motion.sample_match(now)))
    }
}

pub(crate) fn receives_pointer(tree: &Tree, node: NodeId) -> bool {
    node != tree.overlay_root()
        && tree.node(node).is_some_and(|core| !core.flags.contains(NodeFlags::POINTER_EVENTS_NONE))
        && tree.is_shown(node)
        && !tree.is_inert(node)
}
