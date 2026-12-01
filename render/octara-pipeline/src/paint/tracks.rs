//! Presentation-clock timing and sampled scroll placements.

use super::scrollbars::{AXES, thumb_translation};
use crate::motion::NodeMotion;
use octara_model::geometry::Vec2;
use octara_model::identity::EntityMap;
use octara_model::motion::TranslationTrack;
use octara_model::paint::{ScrollPlacementPool, ScrollPlacements};
use octara_model::scroll::ActiveScrollTrack;
use octara_runtime::engine::ScrollRange;
use octara_tree::NodeId;
use std::sync::Arc;

pub(super) type Blink = (NodeId, u64, f64);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ScrollTrackPlacement {
    pub active: ActiveScrollTrack,
    pub range: ScrollRange,
    pub thumb_travel: [f32; 2],
}

pub(super) fn sample_scroll_tracks(
    base: &ScrollPlacements,
    tracks: &EntityMap<ScrollTrackPlacement>,
    time: f64,
    mut pool: Option<&mut ScrollPlacementPool>,
) -> ScrollPlacements {
    let mut placements = base.clone();
    for (node, motion) in tracks.iter() {
        let Some(mut placement) = base.get(node).cloned() else { continue };
        // The trajectory includes elastic displacement. Only the thumb uses the clamped position.
        let (visual_offset, _) = motion.active.track.sample(time.min(motion.active.horizon_time));
        let logical_offset = motion.range.clamp(visual_offset);
        placement.offset = Vec2::new(-visual_offset.x, -visual_offset.y);
        for (index, bar) in placement.scrollbars.iter_mut().enumerate() {
            if let Some(bar) = bar {
                bar.offset = thumb_translation(AXES[index], logical_offset, motion.range, motion.thumb_travel[index]);
            }
        }
        if let Some(pool) = &mut pool {
            placements.set_recycled(node, Some(placement), pool);
        } else {
            placements.set(node, Some(placement));
        }
    }
    placements
}

#[derive(Debug)]
pub(super) struct Translation {
    pub node: NodeId,
    pub motion: TranslationMotion,
    pub until: f64,
}

#[derive(Debug)]
pub(super) enum TranslationMotion {
    Layout(Arc<NodeMotion>),
    Authored(TranslationTrack),
}

impl Translation {
    pub fn rest_at(&self, now: f64) -> Option<f64> {
        match &self.motion {
            TranslationMotion::Layout(motion) => motion.layout_rest_at(now),
            TranslationMotion::Authored(track) => track.distance.rest_at(now),
        }
    }

    pub fn offset_at(&self, now: f64) -> Option<(NodeId, Vec2)> {
        let offset = match &self.motion {
            TranslationMotion::Layout(motion) => motion.translation(now),
            TranslationMotion::Authored(track) => track.offset(now),
        };
        (offset != Vec2::default()).then_some((self.node, offset))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Timing {
    pub(super) motion_until: Option<f64>,
    pub(super) spring_until: Option<f64>,
    pub(super) blink_start: Option<f64>,
}

impl Timing {
    pub(super) fn combine(self, other: Self) -> Self {
        Self {
            motion_until: self.motion_until.into_iter().chain(other.motion_until).reduce(f64::max),
            spring_until: self.spring_until.into_iter().chain(other.spring_until).reduce(f64::max),
            blink_start: self.blink_start.or(other.blink_start),
        }
    }

    pub(super) fn motion_at(self, time: f64) -> bool {
        self.motion_until.is_some_and(|rest| time < rest)
    }

    pub(super) fn timed_at(self, time: f64) -> bool {
        self.blink_start.is_some() || self.motion_at(time)
    }
}

pub(super) fn caret_visible(start: f64, time: f64) -> bool {
    time.is_finite() && (time - start).max(0.0) % 1.0 < 0.5
}
