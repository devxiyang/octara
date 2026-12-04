//! Analytic presentation tracks and timing curves.

use crate::model::{
    geometry::{Rect, Vec2},
    style::{Transform3D, TransformOrigin},
};

use std::f64::consts::PI;

/// A spring defined by its perceptual duration and bounce. Angular frequency is 2π divided
/// by duration. The damping ratio is 1 − bounce for nonnegative bounce and 1 / (1 + bounce)
/// for negative bounce. Zero bounce is critically damped.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Spring {
    /// Seconds.
    pub duration: f32,
    /// −1 (sluggish) … 0 (no overshoot) … 1 (keeps bouncing).
    pub bounce: f32,
}

impl Spring {
    pub const fn new(duration: f32, bounce: f32) -> Spring {
        assert!(duration > 0.0, "a spring's duration is positive");
        assert!(bounce > -1.0 && bounce < 1.0, "a spring's bounce is in (-1, 1)");
        Spring { duration, bounce }
    }
    fn omega(&self) -> f64 {
        2.0 * PI / self.duration as f64
    }
    fn zeta(&self) -> f64 {
        let b = self.bounce as f64;
        if b >= 0.0 { 1.0 - b } else { 1.0 / (1.0 + b) }
    }
}

/// How a property moves to a new target.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Animation {
    Spring(Spring),
    /// An ease-in-out over the specified seconds, ignoring current velocity.
    EaseInOut(f32),
    EaseOut(f32),
    /// No motion: the value jumps.
    None,
    Linear(f32),
}

impl Animation {
    pub const fn interactive() -> Self {
        Self::spring(0.15, 0.0)
    }

    pub const fn snappy() -> Self {
        Self::spring(0.22, 0.0)
    }

    pub const fn smooth() -> Self {
        Self::spring(0.34, 0.0)
    }

    pub const fn bouncy() -> Self {
        Self::spring(0.30, 0.16)
    }

    pub const fn spring(duration: f32, bounce: f32) -> Self {
        Self::Spring(Spring::new(duration, bounce))
    }

    pub const fn snappy_with(duration: f32, extra_bounce: f32) -> Self {
        Self::spring(duration, extra_bounce)
    }

    pub const fn ease_out(seconds: f32) -> Self {
        if seconds.is_finite() && seconds > 0.0 { Self::EaseOut(seconds) } else { Self::None }
    }

    pub const fn ease_in_out(seconds: f32) -> Self {
        if seconds.is_finite() && seconds > 0.0 { Self::EaseInOut(seconds) } else { Self::None }
    }

    pub const fn fade(seconds: f32) -> Self {
        Self::ease_in_out(seconds)
    }

    pub const fn linear(seconds: f32) -> Self {
        if seconds.is_finite() && seconds > 0.0 { Self::Linear(seconds) } else { Self::None }
    }

    pub const fn none() -> Self {
        Self::None
    }

    pub const fn is_animated(self) -> bool {
        !matches!(self, Self::None)
    }

    pub fn scaled(self, factor: f32) -> Self {
        if !factor.is_finite() || factor <= 0.0 {
            return Self::None;
        }
        match self {
            Self::Spring(spring) => {
                let duration = spring.duration * factor;
                if duration.is_finite() && duration > 0.0 { Self::spring(duration, spring.bounce) } else { Self::None }
            }
            Self::EaseInOut(seconds) => Self::ease_in_out(seconds * factor),
            Self::EaseOut(seconds) => Self::ease_out(seconds * factor),
            Self::Linear(seconds) => Self::linear(seconds * factor),
            Self::None => Self::None,
        }
    }

    pub const fn spring_parameters(self) -> Option<Spring> {
        match self {
            Self::Spring(spring) => Some(spring),
            _ => None,
        }
    }
}

impl From<Spring> for Animation {
    fn from(s: Spring) -> Animation {
        Animation::Spring(s)
    }
}

/// Presentation parameters attached to the changes from one authoring action.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimationTransaction {
    pub animation: Animation,
    pub velocity: Option<Vec2>,
}

/// The fade Reduce Motion turns opacity and color changes into.
pub const REDUCED_FADE: Animation = Animation::fade(0.14);

/// Property units determine rest thresholds and reduced-motion behavior.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PropClass {
    /// Positions and sizes (logical pixels).
    Spatial,
    /// Opacity (0–1).
    Opacity,
    /// Color channels (0–1).
    Color,
    Factor,
    Angle,
}

impl PropClass {
    /// Below this distance (and this distance per second scaled by ω) a value is at rest.
    pub fn epsilon(self) -> f64 {
        match self {
            PropClass::Spatial => 1.0 / 128.0,
            PropClass::Opacity | PropClass::Color => 1.0 / 1024.0,
            PropClass::Factor => 1.0 / 4096.0,
            PropClass::Angle => 1.0 / 2048.0,
        }
    }
    /// In Reduce Motion, spatial properties jump and other animated properties fade.
    pub fn reduced(self, curve: Animation) -> Animation {
        match (self, curve) {
            (_, Animation::None) => Animation::None,
            (PropClass::Spatial | PropClass::Factor | PropClass::Angle, _) => Animation::None,
            (PropClass::Opacity | PropClass::Color, _) => REDUCED_FADE,
        }
    }
}

/// Velocity-preserving motion between settled border boxes in a single coordinate plane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlipTrack([Track; 4]);

/// Projection of settled content at a timestamp. The clip is in the source plane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlipSample {
    pub transform: Transform3D,
    pub clip: Option<Rect>,
}

impl FlipTrack {
    pub fn new(bounds: Rect) -> Self {
        Self([bounds.x, bounds.y, bounds.w, bounds.h].map(|value| Track::new(f64::from(value))))
    }

    pub fn retarget(&mut self, bounds: Rect, now: f64, curve: Animation) {
        self.retarget_with_velocity(bounds, now, curve, None);
    }

    pub fn retarget_with_velocity(&mut self, bounds: Rect, now: f64, curve: Animation, velocity: Option<Vec2>) {
        let [vx, vy] = velocity.map_or([None; 2], |velocity| [Some(velocity.x), Some(velocity.y)]);
        for ((track, value), speed) in self.0.iter_mut().zip([bounds.x, bounds.y, bounds.w, bounds.h]).zip([vx, vy, None, None]) {
            if curve == Animation::None {
                track.set(f64::from(value));
            } else if let Some(speed) = speed.filter(|speed| speed.is_finite()) {
                track.retarget_with_velocity(f64::from(value), f64::from(speed), now, curve, PropClass::Spatial);
            } else {
                track.retarget(f64::from(value), now, curve, PropClass::Spatial);
            }
        }
    }

    /// Samples velocity in the coordinate plane used to measure this track.
    pub fn translation_velocity(self, now: f64) -> Vec2 {
        Vec2::new(self.0[0].sample(now).1 as f32, self.0[1].sample(now).1 as f32)
    }

    pub fn bounds(self, now: f64) -> Rect {
        let [x, y, w, h] = self.0.map(|value| value.value(now) as f32);
        Rect::new(x, y, w.max(0.0), h.max(0.0))
    }

    pub fn rest_at(self, now: f64) -> Option<f64> {
        self.0.iter().filter_map(|track| track.rest_at(now)).reduce(f64::max)
    }

    pub fn resizing(self, now: f64) -> bool {
        self.0[2..].iter().any(|track| track.moving(now))
    }

    pub fn sample(self, scale_content: bool, settled: Rect, now: f64) -> Option<FlipSample> {
        self.rest_at(now)?;
        let current = self.bounds(now);
        let mut transform =
            Transform3D::default().origin(TransformOrigin::TOP_LEFT).translate(current.x - settled.x, current.y - settled.y, 0.0);
        let mut clip = None;
        if self.resizing(now) {
            if scale_content {
                let axis = |current: f32, settled: f32| if settled > 0.0 { current / settled } else { 1.0 };
                transform = transform.scale(axis(current.w, settled.w), axis(current.h, settled.h), 1.0);
            } else {
                clip = Some(Rect::new(settled.x, settled.y, current.w, current.h));
            }
        }
        Some(FlipSample { transform, clip })
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Segment {
    t0: f64,
    x0: f64,
    v0: f64,
    curve: Animation,
    end: f64,
}

impl Segment {
    /// The offset from the target and the velocity `tau` seconds into the segment.
    fn at(&self, tau: f64) -> (f64, f64) {
        let (x0, v0) = (self.x0, self.v0);
        match self.curve {
            Animation::None => (0.0, 0.0),
            Animation::EaseInOut(d) | Animation::EaseOut(d) | Animation::Linear(d) => {
                let d = d as f64;
                if tau >= d {
                    return (0.0, 0.0);
                }
                let u = tau / d;
                let (e, de) = if matches!(self.curve, Animation::Linear(_)) {
                    (u, 1.0)
                } else if matches!(self.curve, Animation::EaseOut(_)) {
                    (1.0 - (1.0 - u).powi(3), 3.0 * (1.0 - u).powi(2))
                } else if u < 0.5 {
                    (4.0 * u * u * u, 12.0 * u * u)
                } else {
                    (1.0 - (2.0 - 2.0 * u).powi(3) / 2.0, 3.0 * (2.0 - 2.0 * u).powi(2))
                };
                (x0 * (1.0 - e), -x0 * de / d)
            }
            Animation::Spring(s) => {
                let (w, z) = (s.omega(), s.zeta());
                if (z - 1.0).abs() < 1e-9 {
                    let c = v0 + w * x0;
                    let e = (-w * tau).exp();
                    ((x0 + c * tau) * e, (c - w * (x0 + c * tau)) * e)
                } else if z < 1.0 {
                    let wd = w * (1.0 - z * z).sqrt();
                    let b = (v0 + z * w * x0) / wd;
                    let e = (-z * w * tau).exp();
                    let (sin, cos) = (wd * tau).sin_cos();
                    let x = e * (x0 * cos + b * sin);
                    let v = e * (-z * w * (x0 * cos + b * sin) + wd * (-x0 * sin + b * cos));
                    (x, v)
                } else {
                    let r = (z * z - 1.0).sqrt();
                    let (r1, r2) = (-w * (z - r), -w * (z + r));
                    let c2 = (v0 - r1 * x0) / (r2 - r1);
                    let c1 = x0 - c2;
                    let (e1, e2) = ((r1 * tau).exp(), (r2 * tau).exp());
                    (c1 * e1 + c2 * e2, r1 * c1 * e1 + r2 * c2 * e2)
                }
            }
        }
    }

    /// An upper bound of how far from rest the motion can be at `tau`: the larger of the offset
    /// and the velocity over ω.
    fn envelope(&self, tau: f64) -> f64 {
        let (x0, v0) = (self.x0, self.v0);
        let Animation::Spring(s) = self.curve else { return 0.0 };
        let (w, z) = (s.omega(), s.zeta());
        if (z - 1.0).abs() < 1e-9 {
            let c = (v0 + w * x0).abs();
            (x0.abs() + c * (tau + 1.0 / w)) * (-w * tau).exp()
        } else if z < 1.0 {
            let wd = w * (1.0 - z * z).sqrt();
            let a = (x0 * x0 + ((v0 + z * w * x0) / wd).powi(2)).sqrt();
            a * (1.0 + (z * w + wd) / w) * (-z * w * tau).exp()
        } else {
            let r = (z * z - 1.0).sqrt();
            let (r1, r2) = (-w * (z - r), -w * (z + r));
            let c2 = (v0 - r1 * x0) / (r2 - r1);
            let c1 = x0 - c2;
            c1.abs() * (1.0 + r1.abs() / w) * (r1 * tau).exp() + c2.abs() * (1.0 + r2.abs() / w) * (r2 * tau).exp()
        }
    }

    /// When the motion is within `eps` of rest for good (seconds after `t0`).
    fn rest(&self, eps: f64) -> f64 {
        match self.curve {
            Animation::None => 0.0,
            Animation::EaseInOut(d) | Animation::EaseOut(d) | Animation::Linear(d) => d as f64,
            Animation::Spring(_) => {
                if self.envelope(0.0) < eps {
                    return 0.0;
                }
                // Bracket the falling envelope, then bisect to find rest.
                let mut hi = 1.0 / 64.0;
                while self.envelope(hi) >= eps && hi < 3600.0 {
                    hi *= 2.0;
                }
                let mut lo = hi / 2.0;
                for _ in 0..40 {
                    let mid = (lo + hi) / 2.0;
                    if self.envelope(mid) >= eps { lo = mid } else { hi = mid }
                }
                hi
            }
        }
    }
}

/// One animated number: a target and the motion toward it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Track {
    target: f64,
    segment: Option<Segment>,
}

impl Track {
    /// A track at rest at `value`.
    pub fn new(value: f64) -> Track {
        Track { target: value, segment: None }
    }

    pub fn target(&self) -> f64 {
        self.target
    }

    /// The value and velocity at time `t` (seconds).
    pub fn sample(&self, t: f64) -> (f64, f64) {
        match &self.segment {
            Some(s) if t < s.end => {
                let (x, v) = s.at((t - s.t0).max(0.0));
                (self.target + x, v)
            }
            _ => (self.target, 0.0),
        }
    }

    pub fn value(&self, t: f64) -> f64 {
        self.sample(t).0
    }

    /// Moves toward `target` from time `t` with `curve`, starting from where (and how fast) the
    /// track is at `t`. An unchanged target changes nothing.
    pub fn retarget(&mut self, target: f64, t: f64, curve: Animation, class: PropClass) {
        if target == self.target {
            return;
        }
        let (x, v) = self.sample(t);
        self.begin(target, t, curve, class, x, v);
    }

    /// Retarget from the sampled position using the release velocity of a gesture or other input.
    pub fn retarget_with_velocity(&mut self, target: f64, velocity: f64, t: f64, curve: Animation, class: PropClass) {
        self.begin(target, t, curve, class, self.value(t), velocity);
    }

    fn begin(&mut self, target: f64, t: f64, curve: Animation, class: PropClass, x: f64, v: f64) {
        self.target = target;
        let mut s = Segment { t0: t, x0: x - target, v0: v, curve, end: t };
        if matches!(curve, Animation::None) {
            self.segment = None;
            return;
        }
        s.end = t + s.rest(class.epsilon());
        self.segment = (s.end > t).then_some(s);
    }

    /// Changes the curve of a running track without changing its target or current value.
    pub fn retime(&mut self, instant: f64, curve: Animation, class: PropClass) {
        if self.segment.is_some_and(|segment| segment.curve != curve && segment.end > instant) {
            self.retarget_with_velocity(self.target, 0.0, instant, curve, class);
        }
    }

    /// Jumps to `value`: no motion.
    pub fn set(&mut self, value: f64) {
        *self = Track::new(value);
    }

    /// When the track comes to rest, if it is moving at `t`.
    pub fn rest_at(&self, t: f64) -> Option<f64> {
        self.segment.filter(|s| s.end > t).map(|s| s.end)
    }

    pub fn moving(&self, t: f64) -> bool {
        self.rest_at(t).is_some()
    }
}

/// Paint-space translation along a fixed direction on the presentation clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TranslationTrack {
    pub direction: Vec2,
    pub distance: Track,
}

impl TranslationTrack {
    pub fn offset(self, now: f64) -> Vec2 {
        let distance = self.distance.value(now) as f32;
        Vec2::new(self.direction.x * distance, self.direction.y * distance)
    }

    pub fn transform(self, now: f64) -> Option<Transform3D> {
        let offset = self.offset(now);
        (offset != Vec2::default()).then(|| Transform3D::default().translate(offset.x, offset.y, 0.0))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{TextReveal, TextRevealKind, TextRevealTrack};
    use super::*;

    fn moved(curve: Animation) -> Track {
        let mut t = Track::new(0.0);
        t.retarget(100.0, 0.0, curve, PropClass::Spatial);
        t
    }

    #[test]
    fn reveal_frontier_retargets_from_the_sampled_position() {
        let mut reveal = TextReveal::new(TextRevealKind::Gradient { trail_bytes: 4, tint: None, glide_bytes_per_sec: 16.0 }, 8, false);
        let first = TextRevealTrack::update(None, reveal, 0.0);
        assert_eq!(first.opacity(6, 0.5), 0.5);
        reveal.revealed_bytes = 16;
        let second = TextRevealTrack::update(Some(first), reveal, 0.5);
        assert_eq!(second.opacity(6, 0.5), first.opacity(6, 0.5));
        assert_eq!(second.opacity(15, 0.5), 0.0);
        assert_eq!(second.opacity(16, second.rest_at().unwrap()), 1.0);
        assert_eq!(second.opacity(17, f64::INFINITY), 0.0);
        reveal.finished = true;
        assert_eq!(TextRevealTrack::update(Some(second), reveal, 0.5).opacity(17, 0.5), 1.0);
    }

    #[test]
    fn springs_start_where_they_were_and_end_at_the_target() {
        for spring in [Spring::new(0.15, 0.0), Spring::new(0.34, 0.0), Spring::new(0.30, 0.16), Spring::new(0.4, -0.5)] {
            let t = moved(Animation::Spring(spring));
            assert_eq!(t.sample(0.0), (0.0, 0.0));
            let end = t.rest_at(0.0).unwrap();
            assert!(end > spring.duration as f64 * 0.3 && end < spring.duration as f64 * 6.0, "{spring:?}: rest at {end}");
            assert_eq!(t.sample(end), (100.0, 0.0));
            // Within the threshold from a little before the end on.
            let (x, _) = t.sample(end * 0.999);
            assert!((x - 100.0).abs() < 1.0, "{spring:?}: {x}");
        }
    }

    #[test]
    fn bounce_overshoots_and_zero_bounce_does_not() {
        let max = |t: &Track| (0..2000).map(|i| t.value(i as f64 / 1000.0)).fold(f64::MIN, f64::max);
        assert!(max(&moved(Animation::Spring(Spring::new(0.3, 0.3)))) > 101.0);
        assert!(max(&moved(Animation::Spring(Spring::new(0.22, 0.0)))) <= 100.0 + 1e-9);
    }

    #[test]
    fn retargeting_keeps_position_and_velocity() {
        let mut t = moved(Animation::Spring(Spring::new(0.15, 0.0)));
        let (x, v) = t.sample(0.05);
        t.retarget(0.0, 0.05, Animation::Spring(Spring::new(0.15, 0.0)), PropClass::Spatial);
        let (x2, v2) = t.sample(0.05);
        assert!((x - x2).abs() < 1e-9 && (v - v2).abs() < 1e-9);
        assert_eq!(t.target(), 0.0);
        assert_eq!(t.value(10.0), 0.0);
    }

    #[test]
    fn gesture_release_can_move_away_from_an_unchanged_target() {
        let mut track = Track::new(25.0);
        track.retarget_with_velocity(25.0, 180.0, 1.0, Spring::new(0.34, 0.0).into(), PropClass::Spatial);
        assert_eq!(track.sample(1.0), (25.0, 180.0));
        assert!(track.value(1.01) > 25.0);
        assert_eq!(track.sample(track.rest_at(1.0).unwrap()), (25.0, 0.0));
    }

    #[test]
    fn flip_clip_keeps_unit_scale_while_scale_matches_the_sampled_box() {
        let first = Rect::new(10.0, 20.0, 60.0, 40.0);
        let last = Rect::new(70.0, 60.0, 120.0, 80.0);
        let mut track = FlipTrack::new(first);
        track.retarget(last, 1.0, Animation::EaseInOut(1.0));
        let clip = track.sample(false, last, 1.5).unwrap();
        assert_eq!(clip.clip, Some(Rect::new(70.0, 60.0, 90.0, 60.0)));
        assert_eq!(clip.transform.translation, [-30.0, -20.0, 0.0]);
        assert_eq!(clip.transform.scale, [1.0; 3]);
        let scale = track.sample(true, last, 1.5).unwrap();
        assert_eq!(scale.clip, None);
        assert_eq!(scale.transform.scale, [0.75, 0.75, 1.0]);
        assert_eq!(crate::model::style::project_plane_rect(&scale.transform.device_matrix(last, 1.0), last), Some(track.bounds(1.5)));
        assert!(track.sample(false, last, 2.0).is_none());

        track.retarget(last, 1.5, Animation::None);
        assert_eq!(track.bounds(1.5), last);
        assert!(track.rest_at(1.5).is_none());
    }

    #[test]
    fn sampling_does_not_depend_on_the_frame_rate() {
        let t = moved(Animation::Spring(Spring::new(0.30, 0.16)));
        // The value at 0.1 s is the value at 0.1 s, however it is reached: the track is a function.
        assert_eq!(t.value(0.1), t.value(0.1));
        let end = t.rest_at(0.0).unwrap();
        for hz in [24.0, 60.0, 120.0, 240.0] {
            let frames = (end * hz).ceil() as usize + 1;
            let last = t.value(frames as f64 / hz);
            assert_eq!(last, 100.0, "at rest after the end at {hz} Hz");
        }
    }

    #[test]
    fn velocity_is_the_derivative() {
        for spring in [Spring::new(0.15, 0.0), Spring::new(0.30, 0.16), Spring::new(0.5, -0.4)] {
            let t = moved(Animation::Spring(spring));
            for ms in [10.0, 40.0, 90.0] {
                let s = ms / 1000.0;
                let h = 1e-6;
                let numeric = (t.value(s + h) - t.value(s - h)) / (2.0 * h);
                let (_, v) = t.sample(s);
                assert!((numeric - v).abs() < 1e-3 * v.abs().max(1.0), "{spring:?} at {ms} ms: {numeric} vs {v}");
            }
        }
    }

    #[test]
    fn fades_instants_and_unchanged_targets() {
        let t = moved(Animation::EaseInOut(0.2));
        assert!((t.value(0.1) - 50.0).abs() < 1e-3, "halfway at half the time");
        assert!((t.rest_at(0.0).unwrap() - 0.2).abs() < 1e-6);
        let t = moved(Animation::None);
        assert_eq!((t.value(0.0), t.moving(0.0)), (100.0, false));
        let mut t = moved(Animation::Spring(Spring::new(0.15, 0.0)));
        let before = t;
        t.retarget(100.0, 0.1, Animation::Spring(Spring::new(0.34, 0.0)), PropClass::Spatial);
        assert_eq!(t, before, "the same target changes nothing");
    }

    #[test]
    fn reduce_motion_maps_by_class() {
        let c = Animation::Spring(Spring::new(0.15, 0.0));
        assert_eq!(PropClass::Spatial.reduced(c), Animation::None);
        assert_eq!(PropClass::Opacity.reduced(c), REDUCED_FADE);
        assert_eq!(PropClass::Color.reduced(Animation::None), Animation::None);
    }
}
