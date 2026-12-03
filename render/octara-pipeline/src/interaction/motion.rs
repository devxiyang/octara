//! Logical layout motion for semantic input before GPU spatial data is available.

use crate::{layout::LayoutKernel, projected::DenseProjected};
use octara_core::model::geometry::Rect;
use octara_core::model::motion::{Curve, FlipMode, FlipSample, FlipTrack};
use octara_core::tree::{NodeId, Tree};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct LayoutFlip {
    track: FlipTrack,
    target: Rect,
    mode: FlipMode,
}

impl LayoutFlip {
    pub(super) fn sample(self, bounds: Rect, now: f64) -> Option<FlipSample> {
        let mut sample = self.track.sample(self.mode, self.target, now)?;
        sample.clip = sample.clip.map(|clip| Rect::new(bounds.x, bounds.y, clip.w, clip.h));
        Some(sample)
    }
}

#[derive(Default)]
pub(super) struct LayoutMotions {
    entries: DenseProjected<LayoutFlip>,
    expired: Vec<NodeId>,
}

impl LayoutMotions {
    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn get(&self, node: NodeId) -> Option<LayoutFlip> {
        self.entries.get(node).copied()
    }

    pub(super) fn project(&mut self, tree: &Tree, layout: &LayoutKernel, now: Option<f64>) -> Option<Duration> {
        self.entries.begin();
        self.expired.extend(self.entries.iter().filter_map(|(node, flip)| {
            let expired = !tree.is_live(node)
                || tree.visual(node).motion.layout == Curve::Instant
                || now.is_none_or(|time| flip.track.rest_at(time).is_none());
            expired.then_some(node)
        }));
        for node in self.expired.drain(..) {
            self.entries.remove(node);
        }
        let now = now?;
        for (node, from, target) in layout.layout_motion_changes() {
            let motion = tree.visual(node).motion;
            if motion.layout == Curve::Instant || !tree.is_live(node) {
                continue;
            }
            let mut track = self.get(node).map_or_else(|| FlipTrack::new(from), |pose| pose.track);
            track.retarget(target, now, motion.layout);
            let flip = track.rest_at(now).map(|_| LayoutFlip { track, target, mode: motion.flip });
            self.entries.set(node, flip);
        }
        self.entries.iter().filter_map(|(_, flip)| Duration::try_from_secs_f64(flip.track.rest_at(now)?).ok()).min()
    }

    pub(super) fn commit(&mut self) {
        self.entries.commit();
    }

    pub(super) fn rollback(&mut self) {
        self.entries.rollback();
    }
}
