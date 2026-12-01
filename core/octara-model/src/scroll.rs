//! Scroll policy, state, and analytic tracks shared by the runtime and compositor.

use std::f64::consts::{PI, TAU};

use serde::{Deserialize, Serialize};

use crate::{geometry::Vec2, motion::Spring};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScrollAxes {
    X,
    Y,
    #[default]
    Both,
}

impl ScrollAxes {
    pub const fn allows_x(self) -> bool {
        matches!(self, Self::X | Self::Both)
    }

    pub const fn allows_y(self) -> bool {
        matches!(self, Self::Y | Self::Both)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OverscrollBehavior {
    #[default]
    PlatformDefault,
    Bounce,
    Clamp,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScrollChaining {
    #[default]
    Parent,
    Stop,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum ScrollAnchorPolicy {
    #[default]
    None,
    MaintainFirstVisible,
    FollowTail {
        threshold_px: f32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ScrollSnap {
    /// Snap to viewport-sized pages along the scroll axes.
    Page,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScrollPolicy {
    pub axes: ScrollAxes,
    pub overscroll: OverscrollBehavior,
    pub chaining: ScrollChaining,
    pub anchor: ScrollAnchorPolicy,
    pub snap: Option<ScrollSnap>,
    /// Animate discrete wheel input when motion is enabled.
    pub smooth_wheel: bool,
}

impl Default for ScrollPolicy {
    fn default() -> Self {
        Self {
            axes: ScrollAxes::default(),
            overscroll: OverscrollBehavior::default(),
            chaining: ScrollChaining::default(),
            anchor: ScrollAnchorPolicy::default(),
            snap: None,
            smooth_wheel: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum ScrollActivity {
    #[default]
    Idle,
    DirectDrag,
    ThumbDrag {
        anchor_ratio: f32,
    },
    Momentum,
    Rebounding,
    Programmatic,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ScrollState {
    /// Clamped logical offset in pixels.
    pub offset: Vec2,
    /// Visual displacement beyond the logical offset, in pixels.
    pub overscroll: Vec2,
    /// Instantaneous velocity in logical pixels per second.
    pub velocity: Vec2,
    pub activity: ScrollActivity,
}

/// Inclusive bounds in scroll coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ScrollWindow {
    pub min: Vec2,
    pub max: Vec2,
}

impl ScrollWindow {
    pub fn contains(self, position: Vec2) -> bool {
        (self.min.x..=self.max.x).contains(&position.x) && (self.min.y..=self.max.y).contains(&position.y)
    }
}

/// An analytic scroll trajectory on the clock shared by input and presentation.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum ScrollTrack {
    Spring {
        origin: Vec2,
        target: Vec2,
        velocity: Vec2,
        #[serde(with = "SpringFields")]
        params: Spring,
        start_s: f64,
    },
    Decay {
        origin: Vec2,
        velocity: Vec2,
        /// Fraction of velocity remaining after one millisecond, in (0, 1].
        rate_per_ms: f64,
        start_s: f64,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Spring")]
struct SpringFields {
    duration: f32,
    bounce: f32,
}

/// A track and the next instant at which the runtime must reconcile it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActiveScrollTrack {
    pub track: ScrollTrack,
    pub horizon_time: f64,
}

impl ScrollTrack {
    /// Rebases the trajectory when content moves in the scrollport.
    pub fn translated(self, delta: Vec2) -> Self {
        let add = |position: Vec2| Vec2::new(position.x + delta.x, position.y + delta.y);
        match self {
            Self::Spring { origin, target, velocity, params, start_s } => {
                Self::Spring { origin: add(origin), target: add(target), velocity, params, start_s }
            }
            Self::Decay { origin, velocity, rate_per_ms, start_s } => Self::Decay { origin: add(origin), velocity, rate_per_ms, start_s },
        }
    }

    pub fn start_time(self) -> f64 {
        match self {
            Self::Spring { start_s, .. } | Self::Decay { start_s, .. } => start_s,
        }
    }

    /// Samples position and velocity (logical pixels and pixels per second).
    /// Timestamps before the start sample the initial state.
    pub fn sample(self, t: f64) -> (Vec2, Vec2) {
        let elapsed = (t - self.start_time()).max(0.0);
        let (x, y) = self.axis_tracks();
        let (x, vx) = x.sample(elapsed);
        let (y, vy) = y.sample(elapsed);
        (Vec2::new(x as f32, y as f32), Vec2::new(vx as f32, vy as f32))
    }

    /// Vertical positions reached from the start of the track through the supplied deadline.
    pub fn vertical_span(self, deadline: f64) -> (f32, f32) {
        let elapsed = (deadline - self.start_time()).max(0.0);
        let (_, axis) = self.axis_tracks();
        let start = axis.sample(0.0).0;
        let end = axis.sample(elapsed).0;
        let (mut min, mut max) = (start.min(end), start.max(end));
        if let AxisTrack::Spring { origin, target, velocity, omega, damping } = axis {
            let (position, speed) = damping.responses(origin - target, velocity / omega);
            if let Some((first, spacing)) = speed.next_zero(0.0) {
                // Oscillating extrema recede toward the target. The first two bound
                // all the later peaks. Non-oscillating springs have at most one turn.
                for time in [Some(first), spacing.map(|spacing| first + spacing)].into_iter().flatten() {
                    if time <= elapsed * omega {
                        let value = target + position.at(time);
                        min = min.min(value);
                        max = max.max(value);
                    }
                }
            }
        }
        (min as f32, max as f32)
    }

    /// The first time either axis leaves the inclusive window.
    pub fn crossing_time(self, bounds: ScrollWindow) -> Option<f64> {
        self.crossing_after(bounds, self.start_time())
    }

    /// Finds the first exit from the window at or after the given timestamp.
    /// An outside position counts immediately. Touching a boundary and turning inward
    /// stays inside the window.
    pub fn crossing_after(self, bounds: ScrollWindow, after: f64) -> Option<f64> {
        let start = self.start_time();
        let elapsed = (after - start).max(0.0);
        let (x, y) = self.axis_tracks();
        [
            x.crossing(f64::from(bounds.min.x), f64::from(bounds.max.x), elapsed),
            y.crossing(f64::from(bounds.min.y), f64::from(bounds.max.y), elapsed),
        ]
        .into_iter()
        .flatten()
        .reduce(f64::min)
        .map(|time| (start + time).max(after))
    }

    /// The time at which both axes settle within the given pixel tolerance for good.
    /// For springs this bounds displacement and velocity divided by angular frequency.
    /// For decay it bounds the remaining travel.
    pub fn rest_time(self, tolerance: f32) -> f64 {
        let limit = f64::from(tolerance.max(0.0));
        let (x, y) = self.axis_tracks();
        self.start_time() + x.rest(limit).max(y.rest(limit))
    }

    fn axis_tracks(self) -> (AxisTrack, AxisTrack) {
        match self {
            Self::Spring { origin, target, velocity, params, .. } => {
                let omega = TAU / f64::from(params.duration);
                let damping = SpringDamping::from_bounce(f64::from(params.bounce));
                let axis = |origin: f32, target: f32, velocity: f32| AxisTrack::Spring {
                    origin: f64::from(origin),
                    target: f64::from(target),
                    velocity: f64::from(velocity),
                    omega,
                    damping,
                };
                (axis(origin.x, target.x, velocity.x), axis(origin.y, target.y, velocity.y))
            }
            Self::Decay { origin, velocity, rate_per_ms, .. } => {
                let rate = -1000.0 * rate_per_ms.ln();
                let axis = |origin: f32, velocity: f32| AxisTrack::Decay { origin: f64::from(origin), velocity: f64::from(velocity), rate };
                (axis(origin.x, velocity.x), axis(origin.y, velocity.y))
            }
        }
    }
}

#[derive(Clone, Copy)]
enum AxisTrack {
    Spring { origin: f64, target: f64, velocity: f64, omega: f64, damping: SpringDamping },
    Decay { origin: f64, velocity: f64, rate: f64 },
}

impl AxisTrack {
    fn sample(self, elapsed: f64) -> (f64, f64) {
        match self {
            Self::Spring { origin, target, velocity, omega, damping } => {
                if elapsed == 0.0 {
                    return (origin, velocity);
                }
                let (position, speed) = damping.responses(origin - target, velocity / omega);
                let time = elapsed * omega;
                (target + position.at(time), speed.at(time) * omega)
            }
            Self::Decay { origin, velocity, rate } => {
                if elapsed == 0.0 || velocity == 0.0 {
                    return (origin, velocity);
                }
                let offset = decay_travel(velocity, rate, elapsed);
                let remaining_speed = if rate == 0.0 { velocity } else { velocity * (-rate * elapsed).exp() };
                (origin + offset, remaining_speed)
            }
        }
    }

    fn crossing(self, min: f64, max: f64, elapsed: f64) -> Option<f64> {
        match self {
            Self::Spring { origin, target, velocity, omega, damping } => {
                if elapsed == 0.0 && (origin < min || origin > max) {
                    return Some(0.0);
                }
                let (position, speed) = damping.responses(origin - target, velocity / omega);
                position.exit(speed, min - target, max - target, elapsed * omega).map(|time| elapsed.max(time / omega))
            }
            Self::Decay { origin, velocity, rate } => {
                let (min, max) = (min - origin, max - origin);
                let offset = decay_travel(velocity, rate, elapsed);
                if offset < min || offset > max {
                    return Some(elapsed);
                }
                if velocity == 0.0 {
                    return None;
                }

                let distance = if velocity > 0.0 { max } else { -min };
                let speed = velocity.abs();
                let time = if rate == 0.0 {
                    distance / speed
                } else {
                    let remaining_speed = (-rate).mul_add(distance, speed);
                    if remaining_speed <= 0.0 {
                        return None;
                    }
                    if remaining_speed > 0.5 * speed {
                        -(-rate * distance / speed).ln_1p() / rate
                    } else {
                        (speed / remaining_speed).ln() / rate
                    }
                };
                time.is_finite().then_some(time.max(elapsed))
            }
        }
    }

    fn rest(self, limit: f64) -> f64 {
        match self {
            Self::Spring { origin, target, velocity, omega, damping } => {
                let displacement = origin - target;
                let speed = velocity / omega;
                let (position, motion) = damping.responses(displacement, speed);
                let acceleration = damping.acceleration(displacement, speed);
                let acceleration = damping.response(acceleration, damping.acceleration(speed, acceleration));
                position.rest(motion, limit).max(motion.rest(acceleration, limit)) / omega
            }
            Self::Decay { velocity, rate, .. } => {
                if velocity == 0.0 || limit.is_infinite() {
                    return 0.0;
                }
                if rate == 0.0 {
                    return f64::INFINITY;
                }
                ((velocity.abs() / rate / limit).ln() / rate).max(0.0)
            }
        }
    }
}

fn decay_travel(velocity: f64, rate: f64, elapsed: f64) -> f64 {
    if velocity == 0.0 || elapsed == 0.0 {
        0.0
    } else if rate == 0.0 {
        velocity * elapsed
    } else {
        (velocity / rate) * -(-rate * elapsed).exp_m1()
    }
}

#[derive(Clone, Copy)]
enum SpringDamping {
    Under { ratio: f64, frequency: f64 },
    Critical,
    Over { ratio: f64, slow: f64, fast: f64 },
}

impl SpringDamping {
    fn from_bounce(bounce: f64) -> Self {
        // Match motion::Spring's damping ratio. Normalize time by its angular frequency.
        let ratio = if bounce >= 0.0 { 1.0 - bounce } else { 1.0 / (1.0 + bounce) };
        if ratio < 1.0 {
            Self::Under { ratio, frequency: ((1.0 - ratio) * (1.0 + ratio)).sqrt() }
        } else if ratio == 1.0 {
            Self::Critical
        } else {
            let fast = ratio + ((ratio - 1.0) * (ratio + 1.0)).sqrt();
            Self::Over { ratio, slow: 1.0 / fast, fast }
        }
    }

    fn acceleration(self, position: f64, speed: f64) -> f64 {
        let ratio = match self {
            Self::Under { ratio, .. } | Self::Over { ratio, .. } => ratio,
            Self::Critical => 1.0,
        };
        (-2.0 * ratio).mul_add(speed, -position)
    }

    fn responses(self, displacement: f64, speed: f64) -> (Response, Response) {
        (self.response(displacement, speed), self.response(speed, self.acceleration(displacement, speed)))
    }

    fn response(self, initial: f64, derivative: f64) -> Response {
        match self {
            Self::Under { ratio, frequency } => {
                let sine = ratio.mul_add(initial, derivative) / frequency;
                Response::Oscillating { cosine: initial, sine, damping: ratio, frequency }
            }
            Self::Critical => Response::Critical { initial, slope: derivative + initial },
            Self::Over { slow, fast, .. } => {
                let fast_weight = -slow.mul_add(initial, derivative) / (fast - slow);
                Response::Overdamped { initial, fast_weight, slow, fast }
            }
        }
    }
}

/// A scalar spring solution in time measured in units of 1 / angular frequency.
/// Derivatives have the same form, so their zeros partition the solution into monotone intervals.
#[derive(Clone, Copy)]
enum Response {
    Oscillating { cosine: f64, sine: f64, damping: f64, frequency: f64 },
    Critical { initial: f64, slope: f64 },
    Overdamped { initial: f64, fast_weight: f64, slow: f64, fast: f64 },
}

impl Response {
    fn at(self, time: f64) -> f64 {
        if time.is_infinite() {
            return 0.0;
        }
        match self {
            Self::Oscillating { cosine, sine, damping, frequency } => {
                let (sin, cos) = (frequency * time).sin_cos();
                cosine.mul_add(cos, sine * sin) * (-damping * time).exp()
            }
            Self::Critical { initial, slope } => {
                let decay = (-time).exp();
                if decay == 0.0 { 0.0 } else { slope.mul_add(time, initial) * decay }
            }
            Self::Overdamped { initial, fast_weight, slow, fast } => {
                let exponent_gap = (slow - fast) * time;
                if exponent_gap > -1.0 {
                    fast_weight.mul_add(exponent_gap.exp_m1(), initial) * (-slow * time).exp()
                } else {
                    (initial - fast_weight) * (-slow * time).exp() + fast_weight * (-fast * time).exp()
                }
            }
        }
    }

    /// The first zero strictly after the requested time and the spacing of subsequent zeros.
    fn next_zero(self, after: f64) -> Option<(f64, Option<f64>)> {
        match self {
            Self::Oscillating { cosine, sine, frequency, .. } => {
                if cosine == 0.0 && sine == 0.0 {
                    return None;
                }
                let half_period = PI / frequency;
                let phase = (-cosine).atan2(sine);
                let wait = (phase - frequency * after).rem_euclid(PI) / frequency;
                let zero = after + wait;
                Some((if zero > after { zero } else { after + half_period }, Some(half_period)))
            }
            Self::Critical { initial, slope } => {
                let zero = -initial / slope;
                (zero > after && zero.is_finite()).then_some((zero, None))
            }
            Self::Overdamped { initial, fast_weight, slow, fast } => {
                let slow_weight = initial - fast_weight;
                let ratio = -fast_weight / slow_weight;
                if ratio <= 0.0 {
                    return None;
                }
                let log = if (0.5..=1.5).contains(&ratio) { (-initial / slow_weight).ln_1p() } else { ratio.ln() };
                let zero = log / (fast - slow);
                (zero > after && zero.is_finite()).then_some((zero, None))
            }
        }
    }

    fn exit(self, derivative: Self, min: f64, max: f64, after: f64) -> Option<f64> {
        let outside = |value| value < min || value > max;
        let mut start = after;
        let mut value = self.at(start);
        if outside(value) {
            return Some(start);
        }

        if let Some((first, spacing)) = derivative.next_zero(after) {
            // Successive oscillating extrema alternate and shrink toward zero. The next
            // two cover both directions, so later extrema cannot leave a window they fit in.
            for end in [Some(first), spacing.map(|spacing| first + spacing)].into_iter().flatten() {
                let extremum = self.at(end);
                if outside(extremum) {
                    return Some(self.exit_between(start, end, value, extremum, min, max));
                }
                start = end;
                value = extremum;
            }
            if spacing.is_some() {
                return None;
            }
        }

        // The final nonoscillating interval approaches zero monotonically.
        if outside(0.0) {
            let end = find_later(start, |time| outside(self.at(time)));
            Some(self.exit_between(start, end, value, 0.0, min, max))
        } else {
            None
        }
    }

    fn exit_between(self, start: f64, end: f64, value: f64, beyond: f64, min: f64, max: f64) -> f64 {
        let boundary = if beyond < min { min } else { max };
        if value == boundary {
            return start;
        }
        bisect(start, end, |time| {
            let value = self.at(time);
            if beyond < min { value < boundary } else { value > boundary }
        })
    }

    fn rest(self, derivative: Self, limit: f64) -> f64 {
        let outside = |time| self.at(time).abs() > limit;
        if limit == 0.0 {
            return if self.at(0.0) == 0.0 && derivative.at(0.0) == 0.0 { 0.0 } else { f64::INFINITY };
        }
        if let Some((first, spacing)) = derivative.next_zero(0.0) {
            if let Some(spacing) = spacing {
                if outside(first) {
                    let Self::Oscillating { damping, .. } = self else { unreachable!("oscillating response") };
                    // Each absolute extremum is the previous one times exp(-damping * spacing).
                    let peaks = ((self.at(first).abs() / limit).ln() / (damping * spacing)).floor();
                    let mut last = peaks.mul_add(spacing, first);
                    // Confirm the index against the curve at the threshold, where rounding can
                    // choose either of two adjacent extrema.
                    if !outside(last) {
                        last = (peaks - 1.0).mul_add(spacing, first);
                    }
                    if outside(last + spacing) {
                        last += spacing;
                    }
                    return bisect(last, last + spacing, |time| !outside(time));
                }
                return if outside(0.0) { bisect(0.0, first, |time| !outside(time)) } else { 0.0 };
            }

            if outside(first) {
                let end = find_later(first, |time| !outside(time));
                return bisect(first, end, |time| !outside(time));
            }
        }
        if outside(0.0) { bisect(0.0, find_later(0.0, |time| !outside(time)), |time| !outside(time)) } else { 0.0 }
    }
}

fn find_later(start: f64, reached: impl Fn(f64) -> bool) -> f64 {
    let mut end = (2.0 * start).max(1.0);
    while end.is_finite() && !reached(end) {
        end *= 2.0;
    }
    end
}

/// Narrows the monotone transition to the adjacent representable times that bracket it.
fn bisect(mut lo: f64, mut hi: f64, reached: impl Fn(f64) -> bool) -> f64 {
    loop {
        let mid = lo.midpoint(hi);
        if !(lo < mid && mid < hi) {
            return hi;
        }
        if reached(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(min: (f32, f32), max: (f32, f32)) -> ScrollWindow {
        ScrollWindow { min: min.into(), max: max.into() }
    }

    fn near(actual: f64, expected: f64, tolerance: f64) {
        assert!((actual - expected).abs() <= tolerance, "{actual} != {expected} within {tolerance}");
    }

    #[test]
    fn discrete_wheel_smoothing_defaults_on_and_can_be_disabled() {
        assert!(ScrollPolicy::default().smooth_wheel);
        let omitted = serde_json::from_str::<ScrollPolicy>(r#"{"axes":"X"}"#).unwrap();
        assert_eq!(omitted.axes, ScrollAxes::X);
        assert!(omitted.smooth_wheel);
        let disabled = serde_json::from_str::<ScrollPolicy>(r#"{"smooth_wheel":false}"#).unwrap();
        assert!(!disabled.smooth_wheel);
    }

    #[test]
    fn decay_crosses_the_first_axis_at_the_analytic_time() {
        let track =
            ScrollTrack::Decay { origin: Vec2::new(10.0, 20.0), velocity: Vec2::new(100.0, -250.0), rate_per_ms: 0.998, start_s: 7.5 };
        let bounds = window((0.0, 0.0), (30.0, 100.0));
        let rate = -1000.0 * 0.998_f64.ln();
        let time = track.crossing_time(bounds).unwrap();
        near(time, 7.5 - (-rate * 20.0 / 250.0).ln_1p() / rate, 1e-13);
        let (position, velocity) = track.sample(time);
        near(position.y.into(), 0.0, 1e-10);
        near(velocity.y.into(), -250.0 + rate * 20.0, 1e-5);
        assert!((10.0..30.0).contains(&position.x));
        assert_eq!(track.crossing_after(bounds, time + 0.01), Some(time + 0.01));
        assert_eq!(track.crossing_after(bounds, 7.0), Some(time));

        let tolerance = 0.25;
        let rest = track.rest_time(tolerance);
        near(rest, 7.5 + (250.0 / rate / f64::from(tolerance)).ln() / rate, 1e-13);
        assert!(rest > time);
        assert_eq!(track.crossing_time(window((-200.0, -200.0), (200.0, 200.0))), None);
    }

    #[test]
    fn decay_handles_linear_and_near_linear_motion() {
        let bounds = window((0.0, 0.0), (0.0, 1.0));
        for rate_per_ms in [1.0, 1.0_f64.next_down()] {
            let track = ScrollTrack::Decay { origin: Vec2::default(), velocity: Vec2::new(0.0, 1000.0), rate_per_ms, start_s: 0.0 };
            let time = track.crossing_time(bounds).unwrap();
            near(time, 0.001, 1e-15);
            assert_eq!(track.sample(time).0, Vec2::new(0.0, 1.0));
        }
    }

    #[test]
    fn vertical_span_covers_turns_before_the_track_deadline() {
        for bounce in [-0.4, 0.0, 0.6] {
            let track = ScrollTrack::Spring {
                origin: Vec2::new(0.0, 180.0),
                target: Vec2::new(0.0, 390.0),
                velocity: Vec2::new(0.0, -3500.0),
                params: Spring { duration: 0.25, bounce },
                start_s: 8.0,
            };
            let (min, max) = track.vertical_span(8.45);
            assert!(min < 180.0);
            assert!(max >= track.sample(8.45).0.y);
            for tick in 0..=450 {
                assert!((min..=max).contains(&track.sample(8.0 + f64::from(tick) * 0.001).0.y));
            }
        }
    }

    #[test]
    fn a_decay_can_cross_just_before_its_asymptote() {
        let axis = AxisTrack::Decay { origin: 0.0, velocity: 100.0, rate: 4.0 };
        let limit = 25.0_f64;
        assert_eq!(axis.crossing(0.0, limit, 0.0), None);
        let boundary = limit.next_down();
        let time = axis.crossing(0.0, boundary, 0.0).unwrap();
        near(time, (limit / (limit - boundary)).ln() / 4.0, 1e-13);
    }

    #[test]
    fn spring_finds_transient_and_earliest_exits_in_all_damping_regimes() {
        for bounce in [-0.5, 0.0, 0.4] {
            let track = ScrollTrack::Spring {
                origin: Vec2::default(),
                target: Vec2::new(0.0, 50.0),
                velocity: Vec2::new(1000.0, 0.0),
                params: Spring::new(0.4, bounce),
                start_s: 8.0,
            };
            let bounds = window((-100.0, 0.0), (8.0, 25.0));
            let time = track.crossing_time(bounds).unwrap();
            let (position, velocity) = track.sample(time);
            near(position.x.into(), 8.0, 1e-6);
            assert!(velocity.x > 0.0);
            assert!(position.y < 25.0);
            assert!(bounds.contains(track.sample(time - 0.001).0));
            assert!(!bounds.contains(track.sample(time + 0.001).0));

            let x_only = window((-100.0, 0.0), (8.0, 100.0));
            assert_eq!(track.crossing_time(x_only), Some(time));
            assert!(x_only.contains(track.sample(9.0).0));
            assert_eq!(track.crossing_after(x_only, 9.0), None);
        }
    }

    #[test]
    fn a_touch_at_a_turning_point_stays_inside_the_window() {
        let (position, velocity) = SpringDamping::Critical.responses(0.0, 1.0);
        let peak = position.at(1.0);
        assert_eq!(position.exit(velocity, 0.0, peak, 0.0), None);

        let time = position.exit(velocity, 0.0, peak.next_down(), 0.0).unwrap();
        assert!(time < 1.0);
        near(time, 1.0, 1e-6);
        assert_eq!(position.exit(velocity, 0.0, peak.next_down(), 1.0), Some(1.0));
        assert_eq!(position.exit(velocity, 0.0, peak.next_down(), 1.1), None);
    }

    #[test]
    fn spring_can_leave_a_boundary_from_zero_velocity() {
        for (target, expected) in [(10.0, Some(5.0)), (-10.0, None)] {
            let track = ScrollTrack::Spring {
                origin: Vec2::default(),
                target: Vec2::new(0.0, target),
                velocity: Vec2::default(),
                params: Spring::SNAP,
                start_s: 5.0,
            };
            assert_eq!(track.crossing_time(window((0.0, -20.0), (0.0, 0.0))), expected);
        }
    }

    #[test]
    fn spring_continuation_can_find_the_opposite_boundary() {
        let track = ScrollTrack::Spring {
            origin: Vec2::default(),
            target: Vec2::default(),
            velocity: Vec2::new(1000.0, 0.0),
            params: Spring::new(0.4, 0.8),
            start_s: 0.0,
        };
        let bounds = window((-10.0, 0.0), (10.0, 0.0));
        near(track.sample(track.crossing_time(bounds).unwrap()).0.x.into(), 10.0, 1e-6);
        assert!(bounds.contains(track.sample(0.2).0));
        let (position, velocity) = track.sample(track.crossing_after(bounds, 0.2).unwrap());
        near(position.x.into(), -10.0, 1e-6);
        assert!(velocity.x < 0.0);
    }

    #[test]
    fn spring_stays_at_rest_after_the_last_position_or_velocity_crossing() {
        for params in [Spring::new(0.4, -0.9), Spring::SNAP, Spring::new(0.4, 0.9)] {
            let target = Vec2::new(0.0, 22.0);
            let track =
                ScrollTrack::Spring { origin: Vec2::new(0.25, -100.0), target, velocity: Vec2::new(400.0, 1000.0), params, start_s: 12.0 };
            let magnitude = |time| {
                let (position, velocity) = track.sample(time);
                let omega = TAU / f64::from(params.duration);
                [
                    f64::from(position.x - target.x).abs(),
                    f64::from(position.y - target.y).abs(),
                    f64::from(velocity.x).abs() / omega,
                    f64::from(velocity.y).abs() / omega,
                ]
                .into_iter()
                .reduce(f64::max)
                .unwrap()
            };
            let rest = track.rest_time(0.25);
            assert!(magnitude(rest - 1e-4) > 0.25, "{params:?}, {rest}");
            near(magnitude(rest), 0.25, 1e-5);
            for index in 0..1000 {
                assert!(magnitude(rest + f64::from(index) * 0.001) <= 0.25001, "{params:?}, {rest}");
            }
            assert_eq!(track.sample(f64::INFINITY), (target, Vec2::default()));
            assert_eq!(track.sample(1e305), (target, Vec2::default()));
        }
    }

    #[test]
    fn spring_track_and_horizon_round_trip() {
        let track = ActiveScrollTrack {
            track: ScrollTrack::Spring {
                origin: Vec2::new(12.0, 0.0),
                target: Vec2::new(5.0, 20.0),
                velocity: Vec2::new(13.0, -18.0),
                params: Spring::POP,
                start_s: 8.125,
            },
            horizon_time: 8.25,
        };
        let data = serde_json::to_string(&track).unwrap();
        assert_eq!(serde_json::from_str::<ActiveScrollTrack>(&data).unwrap(), track);
    }
}
