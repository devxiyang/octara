//! Compositor-only animation state for authored properties and insertion poses.

use octara_core::model::geometry::{Rect, Side};
use octara_core::model::motion::{Animation, AnimationTransaction, PropClass, Track, TransitionPhase};
use octara_core::model::style::{Transform3D, Visual};
use std::time::Duration;

#[derive(Clone, Copy)]
pub(super) struct SpatialTracks {
    axes: [Track; 5],
}

impl SpatialTracks {
    fn new(transform: Transform3D) -> Self {
        Self { axes: components(transform).map(Track::new) }
    }

    fn sample(&mut self, mut transform: Transform3D, clock: Clock, curve: Animation) -> (Transform3D, bool) {
        let mut target = components(transform);
        let angle = self.axes[4].target();
        target[4] = angle + ((target[4] - angle + 180.0).rem_euclid(360.0) - 180.0);
        let classes = [PropClass::Spatial, PropClass::Spatial, PropClass::Factor, PropClass::Factor, PropClass::Angle];
        let [vx, vy] = clock.transaction.and_then(|change| change.velocity).map_or([None; 2], |v| [Some(v.x), Some(v.y)]);
        for (((axis, target), class), velocity) in self.axes.iter_mut().zip(target).zip(classes).zip([vx, vy, None, None, None]) {
            let animation = clock.curve(curve, class);
            if axis.target() != target
                && animation.is_animated()
                && let Some(velocity) = velocity.filter(|v| v.is_finite())
            {
                axis.retarget_with_velocity(target, f64::from(velocity), clock.committed_at.as_secs_f64(), animation, class);
            } else {
                update(axis, target, clock, curve, class);
            }
        }
        let [tx, ty, sx, sy, rotation] = self.axes.map(|axis| axis.value(clock.seconds()) as f32);
        transform.translation[0] = tx;
        transform.translation[1] = ty;
        transform.scale[0] = sx;
        transform.scale[1] = sy;
        transform.rotation[2] = rotation;
        (transform, self.axes.iter().any(|axis| axis.moving(clock.seconds())))
    }
}

fn components(transform: Transform3D) -> [f64; 5] {
    let [tx, ty, _] = transform.translation;
    let [sx, sy, _] = transform.scale;
    [tx, ty, sx, sy, transform.rotation[2]].map(f64::from)
}

pub(super) fn spatial(
    previous: Option<SpatialTracks>,
    visual: &Visual,
    clock: Clock,
    previously_sampled: bool,
    origin: Option<&Visual>,
) -> (Option<Transform3D>, Option<SpatialTracks>, bool) {
    let authored = visual.transform.unwrap_or_default();
    if authored.perspective.is_some()
        || authored.translation[2] != 0.0
        || authored.rotation[..2] != [0.0; 2]
        || authored.scale[2] != 1.0
        || !components(authored).into_iter().all(f64::is_finite)
    {
        return (visual.transform, None, false);
    }
    if previous.is_none() && (!clock.animation(visual.animation).is_animated() || (visual.transform.is_none() && origin.is_none())) {
        return (visual.transform, None, false);
    }
    let mut tracks = previous.unwrap_or_else(|| {
        SpatialTracks::new(if previously_sampled { origin.and_then(|visual| visual.transform).unwrap_or_default() } else { authored })
    });
    let (transform, active) = tracks.sample(authored, clock, visual.animation);
    (if active { Some(transform) } else { visual.transform }, Some(tracks), active)
}

#[derive(Clone, Copy)]
pub(super) struct Clock {
    pub(super) now: Duration,
    pub(super) committed_at: Duration,
    pub(super) reduced: bool,
    pub(super) resizing: bool,
    pub(super) transaction: Option<AnimationTransaction>,
}

impl Clock {
    fn seconds(self) -> f64 {
        self.now.as_secs_f64()
    }

    pub(super) fn animation(self, curve: Animation) -> Animation {
        self.transaction.map_or(curve, |transaction| transaction.animation)
    }

    fn curve(self, curve: Animation, class: PropClass) -> Animation {
        let curve = self.animation(curve);
        if self.resizing {
            Animation::None
        } else if self.reduced {
            class.reduced(curve)
        } else {
            curve
        }
    }
}

pub(super) fn update(track: &mut Track, target: f64, clock: Clock, curve: Animation, class: PropClass) {
    let mut curve = clock.curve(curve, class);
    let changing_color_or_alpha = matches!(class, PropClass::Color | PropClass::Opacity) && track.moving(clock.seconds());
    if clock.reduced && !clock.resizing && clock.transaction.is_none() && changing_color_or_alpha {
        curve = Animation::fade(0.14);
    }
    if curve == Animation::None && (clock.reduced || clock.resizing || track.target() != target || clock.transaction.is_some()) {
        track.set(target);
    } else if track.target() != target {
        track.retarget(target, clock.committed_at.as_secs_f64(), curve, class);
    } else if clock.reduced && changing_color_or_alpha {
        track.retime(clock.seconds(), curve, class);
    }
}

#[derive(Clone, Copy)]
pub(in crate::native::sample) struct Insertion {
    track: Track,
    phase: TransitionPhase,
    opacity: Option<Track>,
    anchor_origin: Option<InsertionOrigin>,
}

#[derive(Clone, Copy)]
pub(in crate::native::sample) struct InsertionOrigin {
    pub(in crate::native::sample) bounds: Rect,
    pub(in crate::native::sample) anchor: Option<(Rect, Side)>,
    pub(in crate::native::sample) rtl: bool,
}

impl Insertion {
    pub(in crate::native::sample) fn reverse(
        mut track: Track,
        phase: TransitionPhase,
        now: Duration,
        curve: Animation,
        opacity_ratio: f32,
        anchor_origin: Option<InsertionOrigin>,
    ) -> Self {
        let instant = now.as_secs_f64();
        let (progress, speed) = track.sample(instant);
        let ratio = f64::from(opacity_ratio);
        let mut opacity = Track::new((1.0 - progress).clamp(0.0, 1.0) * ratio);
        opacity.retarget_with_velocity(1.0, -speed * ratio, instant, curve, PropClass::Opacity);
        track.retarget(0.0, instant, curve, PropClass::Opacity);
        Self { track, phase, opacity: Some(opacity), anchor_origin }
    }

    pub(super) fn start(visual: &Visual, clock: Clock) -> Option<Self> {
        let phase = visual.transition?.insert;
        let curve = clock.curve(phase.animation, PropClass::Opacity);
        if curve == Animation::None {
            return None;
        }
        let mut track = Track::new(1.0);
        track.retarget(0.0, clock.committed_at.as_secs_f64(), curve, PropClass::Opacity);
        Some(Self { track, phase, opacity: None, anchor_origin: None })
    }

    pub(super) fn sample(
        &mut self,
        clock: Clock,
        bounds: Rect,
        anchor: Option<(Rect, Side)>,
        rtl: bool,
    ) -> Option<(Option<Transform3D>, f32)> {
        let instant = clock.seconds();
        if clock.reduced {
            self.track.retime(instant, Animation::fade(0.14), PropClass::Opacity);
            if let Some(opacity) = &mut self.opacity {
                opacity.retime(instant, Animation::fade(0.14), PropClass::Opacity);
            }
        }
        if clock.resizing || !(self.track.moving(instant) || self.opacity.is_some_and(|opacity| opacity.moving(instant))) {
            return None;
        }
        let t = self.track.value(instant) as f32;
        let origin = self.anchor_origin.unwrap_or(InsertionOrigin { bounds, anchor, rtl });
        let spatial = (!clock.reduced).then(|| self.phase.transform(t, origin.bounds, origin.anchor, origin.rtl));
        Some((spatial, self.opacity.map_or_else(|| (1.0 - t).clamp(0.0, 1.0), |opacity| opacity.value(instant).max(0.0) as f32)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_uses_the_short_arc_and_retarget_preserves_sampled_pose() {
        let first = Transform3D::default().rotate_z(350.0);
        let target = Transform3D::default().rotate_z(10.0).scale(2.0, 0.5, 1.0);
        let mut tracks = SpatialTracks::new(first);
        let mut clock = Clock { now: Duration::ZERO, committed_at: Duration::ZERO, reduced: false, resizing: false, transaction: None };
        tracks.sample(target, clock, Animation::snappy());
        clock.now = Duration::from_millis(80);
        let (midpoint, true) = tracks.sample(target, clock, Animation::snappy()) else { panic!("expected running tracks") };
        assert!((350.0..370.0).contains(&midpoint.rotation[2]));
        clock.committed_at = clock.now;
        let (retargeted, true) = tracks.sample(first, clock, Animation::snappy()) else { panic!("expected retargeted tracks") };
        assert_eq!(retargeted, midpoint);
    }
}
