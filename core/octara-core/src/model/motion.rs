//! Analytic motion tracks that can be sampled at any frame time.
//!
//! Retargeting starts a new segment from the current position and velocity, keeping motion
//! continuous. Each segment computes its rest time independently of frame cadence.

use crate::model::geometry::{Rect, Vec2};
use crate::model::style::{Transform3D, TransformOrigin};
use crate::model::theme::{Color, ColorValue};
use std::{collections::VecDeque, time::Duration};

/// Estimates recent pointer velocity in logical pixels per second.
pub struct VelocityTracker {
    samples: VecDeque<(Duration, Vec2)>,
    position: Vec2,
}

impl VelocityTracker {
    pub const WINDOW: Duration = Duration::from_millis(100);

    pub fn new(now: Duration) -> Self {
        Self { samples: VecDeque::from([(now, Vec2::default())]), position: Vec2::default() }
    }

    /// Adds a displacement at a monotonic timestamp and returns the current velocity.
    pub fn push(&mut self, at: Duration, delta: Vec2) -> Vec2 {
        self.position = Vec2::new(self.position.x + delta.x, self.position.y + delta.y);
        let at = self.samples.back().map_or(at, |(last, _)| at.max(*last));
        if let Some((_, position)) = self.samples.back_mut().filter(|(last, _)| *last == at) {
            *position = self.position;
        } else {
            self.samples.push_back((at, self.position));
        }

        let cutoff = at.saturating_sub(Self::WINDOW);
        while self.samples.get(1).is_some_and(|(time, _)| *time <= cutoff) {
            self.samples.pop_front();
        }
        if let Some((&(first, start), &(second, end))) = self.samples.front().zip(self.samples.get(1))
            && first < cutoff
        {
            let fraction = ((cutoff - first).as_secs_f64() / (second - first).as_secs_f64()) as f32;
            self.samples[0] = (cutoff, Vec2::new(start.x + (end.x - start.x) * fraction, start.y + (end.y - start.y) * fraction));
        }

        let n = self.samples.len() as f64;
        let (sum_t, sum_t2, sum_x, sum_y, sum_tx, sum_ty) =
            self.samples.iter().fold((0.0, 0.0, 0.0, 0.0, 0.0, 0.0), |(sum_t, sum_t2, sum_x, sum_y, sum_tx, sum_ty), &(time, pos)| {
                let t = -(at - time).as_secs_f64();
                let x = f64::from(pos.x);
                let y = f64::from(pos.y);
                (sum_t + t, sum_t2 + t * t, sum_x + x, sum_y + y, sum_tx + t * x, sum_ty + t * y)
            });
        let denominator = n * sum_t2 - sum_t * sum_t;
        if denominator <= f64::EPSILON {
            Vec2::default()
        } else {
            Vec2::new(((n * sum_tx - sum_t * sum_x) / denominator) as f32, ((n * sum_ty - sum_t * sum_y) / denominator) as f32)
        }
    }
}

/// Paint-time reveal for a logical UTF-8 frontier.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TextRevealKind {
    Fade { duration_secs: f32 },
    Gradient { trail_bytes: u32, tint: Option<ColorValue>, glide_bytes_per_sec: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextReveal {
    pub kind: TextRevealKind,
    pub revealed_bytes: usize,
    pub finished: bool,
    /// The prefix that is already visible and should remain fully opaque.
    pub visible_bytes: usize,
    /// Enables this reveal even when reduced motion is active.
    pub allow_reduced_motion: bool,
}

impl TextReveal {
    pub const fn new(kind: TextRevealKind, revealed_bytes: usize, finished: bool) -> Self {
        Self { kind, revealed_bytes, finished, visible_bytes: 0, allow_reduced_motion: false }
    }

    pub fn enabled(self, reduced_motion: bool) -> bool {
        !reduced_motion || self.allow_reduced_motion
    }
}

/// A timestamped reveal shared by native paint and browser projection.
#[derive(Clone, Copy, Debug)]
pub struct TextRevealTrack {
    reveal: TextReveal,
    from: f64,
    start: f64,
}

/// The paint-time state of one text reveal, independent of the glyph geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextRevealSample {
    pub byte_limit: u32,
    pub opaque_through: u32,
    pub curve: RevealCurve,
    pub tint: Option<Color>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RevealCurve {
    Cutoff,
    Fade(f32),
    /// Frontier measured relative to the byte limit, followed by the trail length.
    Gradient {
        frontier: f32,
        trail: f32,
    },
}

impl TextRevealSample {
    pub fn opacity(self, byte_end: usize) -> f32 {
        let byte_end = u32::try_from(byte_end).unwrap_or(u32::MAX);
        if byte_end > self.byte_limit {
            0.0
        } else if byte_end <= self.opaque_through {
            1.0
        } else {
            match self.curve {
                RevealCurve::Cutoff => 1.0,
                RevealCurve::Fade(alpha) => alpha,
                RevealCurve::Gradient { frontier, trail } => {
                    let distance = frontier + (self.byte_limit - byte_end) as f32;
                    if trail == 0.0 { f32::from(distance >= 0.0) } else { (distance / trail).clamp(0.0, 1.0) }
                }
            }
        }
    }

    pub fn color(self, byte_end: usize, base: Color) -> Color {
        let alpha = self.opacity(byte_end);
        let mut components = base.components;
        if let Some(tint) = self.tint.filter(|_| (0.0..1.0).contains(&alpha)) {
            for (component, tint) in components[..3].iter_mut().zip(tint.components) {
                *component = tint + (*component - tint) * alpha;
            }
        }
        components[3] *= alpha;
        Color::new(components)
    }
}

impl TextRevealTrack {
    pub fn update(previous: Option<Self>, reveal: TextReveal, now: f64) -> Self {
        if let Some(previous) = previous.filter(|previous| previous.reveal == reveal) {
            return previous;
        }
        let from =
            previous.filter(|previous| !previous.reveal.finished && previous.reveal.kind == reveal.kind).map_or(
                0.0,
                |previous| match reveal.kind {
                    TextRevealKind::Fade { .. } => previous.reveal.revealed_bytes as f64,
                    TextRevealKind::Gradient { .. } => previous.frontier(now),
                },
            );
        let from = from.max(reveal.visible_bytes as f64).min(reveal.revealed_bytes as f64);
        Self { reveal, from, start: now }
    }

    fn frontier(self, now: f64) -> f64 {
        let target = self.reveal.revealed_bytes as f64;
        match self.reveal.kind {
            TextRevealKind::Gradient { trail_bytes, glide_bytes_per_sec, .. }
                if glide_bytes_per_sec.is_finite() && glide_bytes_per_sec > 0.0 =>
            {
                (self.from + (now - self.start).max(0.0) * f64::from(glide_bytes_per_sec)).min(target + f64::from(trail_bytes))
            }
            _ => target,
        }
    }

    pub fn rest_at(self) -> Option<f64> {
        if self.reveal.finished || self.reveal.revealed_bytes <= self.reveal.visible_bytes {
            return None;
        }
        match self.reveal.kind {
            TextRevealKind::Fade { duration_secs }
                if duration_secs.is_finite() && duration_secs > 0.0 && self.from < self.reveal.revealed_bytes as f64 =>
            {
                Some(self.start + f64::from(duration_secs))
            }
            TextRevealKind::Gradient { trail_bytes, glide_bytes_per_sec, .. }
                if glide_bytes_per_sec.is_finite() && glide_bytes_per_sec > 0.0 =>
            {
                Some(self.start + (self.reveal.revealed_bytes as f64 + f64::from(trail_bytes) - self.from) / f64::from(glide_bytes_per_sec))
            }
            _ => None,
        }
    }

    pub fn tint(self) -> Option<ColorValue> {
        match self.reveal.kind {
            TextRevealKind::Gradient { tint, .. } => tint,
            TextRevealKind::Fade { .. } => None,
        }
    }

    /// Samples the compact shader parameters at the presentation timestamp.
    pub fn sample(self, now: f64, tint: Option<Color>) -> TextRevealSample {
        let limit = if self.reveal.finished { usize::MAX } else { self.reveal.revealed_bytes };
        let mut opaque = self.reveal.visible_bytes;
        let curve = match (self.rest_at().filter(|rest| now < *rest), self.reveal.kind) {
            (Some(rest), TextRevealKind::Fade { .. }) => {
                opaque = opaque.max(self.from as usize);
                RevealCurve::Fade(((now - self.start) / (rest - self.start)).clamp(0.0, 1.0) as f32)
            }
            (Some(_), TextRevealKind::Gradient { trail_bytes, .. }) => {
                RevealCurve::Gradient { frontier: (self.frontier(now) - limit as f64) as f32, trail: trail_bytes as f32 }
            }
            _ => RevealCurve::Cutoff,
        };
        TextRevealSample {
            byte_limit: u32::try_from(limit).unwrap_or(u32::MAX),
            opaque_through: u32::try_from(opaque).unwrap_or(u32::MAX),
            curve,
            tint,
        }
    }

    pub fn opacity(self, byte_end: usize, now: f64) -> f32 {
        if self.reveal.finished {
            return 1.0;
        }
        if byte_end > self.reveal.revealed_bytes {
            return 0.0;
        }
        if byte_end <= self.reveal.visible_bytes {
            return 1.0;
        }
        let Some(rest) = self.rest_at().filter(|rest| now < *rest) else { return 1.0 };
        let byte_end = byte_end as f64;
        let alpha = match self.reveal.kind {
            TextRevealKind::Fade { .. } if byte_end <= self.from => 1.0,
            TextRevealKind::Fade { .. } => (now - self.start) / (rest - self.start),
            TextRevealKind::Gradient { trail_bytes: 0, .. } => f64::from(byte_end <= self.frontier(now)),
            TextRevealKind::Gradient { trail_bytes, .. } => (self.frontier(now) - byte_end) / f64::from(trail_bytes),
        };
        alpha.clamp(0.0, 1.0) as f32
    }

    pub fn color(self, byte_end: usize, now: f64, base: Color, tint: Option<Color>) -> Color {
        let opacity = self.opacity(byte_end, now);
        let mut components = base.components;
        if let Some(tint) = tint.filter(|_| (0.0..1.0).contains(&opacity)) {
            for (component, tint) in components[..3].iter_mut().zip(tint.components) {
                *component = tint + (*component - tint) * opacity;
            }
        }
        components[3] *= opacity;
        Color::new(components)
    }
}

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
    /// Quick and direct: hover, press, toggles (0.25 s).
    pub const SNAP: Spring = Spring::new(0.25, 0.0);
    /// Things coming to rest: values, selection (0.3 s).
    pub const SETTLE: Spring = Spring::new(0.3, 0.0);
    /// Layout moving: rows, panels, sizes (0.4 s).
    pub const REFLOW: Spring = Spring::new(0.4, 0.0);
    /// Moving across the screen: sheets, slides (0.32 s).
    pub const GLIDE: Spring = Spring::new(0.32, 0.0);
    /// A little overshoot: badges, popovers appearing (0.25 s, bounce 0.15).
    pub const POP: Spring = Spring::new(0.25, 0.15);
    /// Shapes changing (0.3 s, bounce 0.16).
    pub const MORPH: Spring = Spring::new(0.3, 0.16);
    /// The named springs above, by name (for tools and docs).
    pub const NAMED: [(&'static str, Spring); 6] = [
        ("SNAP", Spring::SNAP),
        ("SETTLE", Spring::SETTLE),
        ("REFLOW", Spring::REFLOW),
        ("GLIDE", Spring::GLIDE),
        ("POP", Spring::POP),
        ("MORPH", Spring::MORPH),
    ];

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
pub enum Curve {
    Spring(Spring),
    /// An ease-in-out over the specified seconds, ignoring current velocity.
    Fade(f32),
    EaseOut(f32),
    /// No motion: the value jumps.
    Instant,
}

impl From<Spring> for Curve {
    fn from(s: Spring) -> Curve {
        Curve::Spring(s)
    }
}

/// The fade Reduce Motion turns opacity and color changes into.
pub const REDUCED_FADE: Curve = Curve::Fade(0.18);

/// Property units determine rest thresholds and reduced-motion behavior.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PropClass {
    /// Positions and sizes (logical pixels).
    Spatial,
    /// Opacity (0–1).
    Opacity,
    /// Color channels (0–1).
    Color,
}

impl PropClass {
    /// Below this distance (and this distance per second scaled by ω) a value is at rest.
    pub fn epsilon(self) -> f64 {
        match self {
            PropClass::Spatial => 1.0 / 128.0,
            PropClass::Opacity | PropClass::Color => 1.0 / 1024.0,
        }
    }
    /// In Reduce Motion, spatial properties jump and other animated properties fade.
    pub fn reduced(self, curve: Curve) -> Curve {
        match (self, curve) {
            (_, Curve::Instant) => Curve::Instant,
            (PropClass::Spatial, _) => Curve::Instant,
            (_, Curve::EaseOut(_)) => Curve::EaseOut(0.12),
            (PropClass::Opacity | PropClass::Color, _) => REDUCED_FADE,
        }
    }
}

/// How a subtree's changes move (`motion`): one curve for positions and sizes, one for colors
/// (and shadows), one for opacity. Inherited, like text styles.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Motion {
    pub layout: Curve,
    pub flip: FlipMode,
    pub color: Curve,
    pub opacity: Curve,
}

impl Motion {
    /// Nothing moves: changes land at once.
    pub const NONE: Motion = Motion { layout: Curve::Instant, flip: FlipMode::Clip, color: Curve::Instant, opacity: Curve::Instant };
    /// Everything moves on `curve`.
    pub const fn all(curve: Curve) -> Motion {
        Motion { layout: curve, flip: FlipMode::Clip, color: curve, opacity: curve }
    }

    /// Choose how layout size changes appear while the final geometry is already laid out.
    pub const fn with_flip(mut self, mode: FlipMode) -> Self {
        self.flip = mode;
        self
    }
    pub fn is_none(&self) -> bool {
        self.layout == Curve::Instant && self.color == Curve::Instant && self.opacity == Curve::Instant
    }
}

/// Presentation of a layout size transition.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FlipMode {
    /// Translate settled content and reveal it through an animated clip at its original pixel scale.
    #[default]
    Clip,
    /// Stretch settled content to the animated dimensions.
    Scale,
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

    pub fn retarget(&mut self, bounds: Rect, now: f64, curve: Curve) {
        for (track, value) in self.0.iter_mut().zip([bounds.x, bounds.y, bounds.w, bounds.h]) {
            if curve == Curve::Instant {
                track.set(f64::from(value));
            } else {
                track.retarget(f64::from(value), now, curve, PropClass::Spatial);
            }
        }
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

    pub fn sample(self, mode: FlipMode, settled: Rect, now: f64) -> Option<FlipSample> {
        self.rest_at(now)?;
        let current = self.bounds(now);
        let mut transform =
            Transform3D::default().origin(TransformOrigin::TOP_LEFT).translate(current.x - settled.x, current.y - settled.y, 0.0);
        let mut clip = None;
        if self.resizing(now) {
            match mode {
                FlipMode::Clip => clip = Some(Rect::new(settled.x, settled.y, current.w, current.h)),
                FlipMode::Scale => {
                    let axis = |current: f32, settled: f32| if settled > 0.0 { current / settled } else { 1.0 };
                    transform = transform.scale(axis(current.w, settled.w), axis(current.h, settled.h), 1.0);
                }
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
    curve: Curve,
    end: f64,
}

impl Segment {
    /// The offset from the target and the velocity `tau` seconds into the segment.
    fn at(&self, tau: f64) -> (f64, f64) {
        let (x0, v0) = (self.x0, self.v0);
        match self.curve {
            Curve::Instant => (0.0, 0.0),
            Curve::Fade(d) | Curve::EaseOut(d) => {
                let d = d as f64;
                if tau >= d {
                    return (0.0, 0.0);
                }
                let u = tau / d;
                let (e, de) = if matches!(self.curve, Curve::EaseOut(_)) {
                    (1.0 - (1.0 - u).powi(3), 3.0 * (1.0 - u).powi(2))
                } else if u < 0.5 {
                    (4.0 * u * u * u, 12.0 * u * u)
                } else {
                    (1.0 - (2.0 - 2.0 * u).powi(3) / 2.0, 3.0 * (2.0 - 2.0 * u).powi(2))
                };
                (x0 * (1.0 - e), -x0 * de / d)
            }
            Curve::Spring(s) => {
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
        let Curve::Spring(s) = self.curve else { return 0.0 };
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
            Curve::Instant => 0.0,
            Curve::Fade(d) | Curve::EaseOut(d) => d as f64,
            Curve::Spring(_) => {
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
    pub fn retarget(&mut self, target: f64, t: f64, curve: Curve, class: PropClass) {
        if target == self.target {
            return;
        }
        let (x, v) = self.sample(t);
        self.begin(target, t, curve, class, x, v);
    }

    /// Retarget from the sampled position using the release velocity of a gesture or other input.
    pub fn retarget_with_velocity(&mut self, target: f64, velocity: f64, t: f64, curve: Curve, class: PropClass) {
        self.begin(target, t, curve, class, self.value(t), velocity);
    }

    fn begin(&mut self, target: f64, t: f64, curve: Curve, class: PropClass, x: f64, v: f64) {
        self.target = target;
        let mut s = Segment { t0: t, x0: x - target, v0: v, curve, end: t };
        if matches!(curve, Curve::Instant) {
            self.segment = None;
            return;
        }
        s.end = t + s.rest(class.epsilon());
        self.segment = (s.end > t).then_some(s);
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
    use super::*;

    fn moved(curve: Curve) -> Track {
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
        for spring in [Spring::SNAP, Spring::REFLOW, Spring::POP, Spring::new(0.4, -0.5)] {
            let t = moved(Curve::Spring(spring));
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
        assert!(max(&moved(Curve::Spring(Spring::new(0.3, 0.3)))) > 101.0);
        assert!(max(&moved(Curve::Spring(Spring::SETTLE))) <= 100.0 + 1e-9);
    }

    #[test]
    fn retargeting_keeps_position_and_velocity() {
        let mut t = moved(Curve::Spring(Spring::SNAP));
        let (x, v) = t.sample(0.05);
        t.retarget(0.0, 0.05, Curve::Spring(Spring::SNAP), PropClass::Spatial);
        let (x2, v2) = t.sample(0.05);
        assert!((x - x2).abs() < 1e-9 && (v - v2).abs() < 1e-9);
        assert_eq!(t.target(), 0.0);
        assert_eq!(t.value(10.0), 0.0);
    }

    #[test]
    fn gesture_release_can_move_away_from_an_unchanged_target() {
        let mut track = Track::new(25.0);
        track.retarget_with_velocity(25.0, 180.0, 1.0, Spring::GLIDE.into(), PropClass::Spatial);
        assert_eq!(track.sample(1.0), (25.0, 180.0));
        assert!(track.value(1.01) > 25.0);
        assert_eq!(track.sample(track.rest_at(1.0).unwrap()), (25.0, 0.0));
    }

    #[test]
    fn flip_clip_keeps_unit_scale_while_scale_matches_the_sampled_box() {
        let first = Rect::new(10.0, 20.0, 60.0, 40.0);
        let last = Rect::new(70.0, 60.0, 120.0, 80.0);
        let mut track = FlipTrack::new(first);
        track.retarget(last, 1.0, Curve::Fade(1.0));
        let clip = track.sample(FlipMode::Clip, last, 1.5).unwrap();
        assert_eq!(clip.clip, Some(Rect::new(70.0, 60.0, 90.0, 60.0)));
        assert_eq!(clip.transform.translation, [-30.0, -20.0, 0.0]);
        assert_eq!(clip.transform.scale, [1.0; 3]);
        let scale = track.sample(FlipMode::Scale, last, 1.5).unwrap();
        assert_eq!(scale.clip, None);
        assert_eq!(scale.transform.scale, [0.75, 0.75, 1.0]);
        assert_eq!(crate::model::style::project_plane_rect(&scale.transform.device_matrix(last, 1.0), last), Some(track.bounds(1.5)));
        assert!(track.sample(FlipMode::Clip, last, 2.0).is_none());

        track.retarget(last, 1.5, Curve::Instant);
        assert_eq!(track.bounds(1.5), last);
        assert!(track.rest_at(1.5).is_none());
    }

    #[test]
    fn sampling_does_not_depend_on_the_frame_rate() {
        let t = moved(Curve::Spring(Spring::POP));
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
        for spring in [Spring::SNAP, Spring::POP, Spring::new(0.5, -0.4)] {
            let t = moved(Curve::Spring(spring));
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
        let t = moved(Curve::Fade(0.2));
        assert!((t.value(0.1) - 50.0).abs() < 1e-3, "halfway at half the time");
        assert!((t.rest_at(0.0).unwrap() - 0.2).abs() < 1e-6);
        let t = moved(Curve::Instant);
        assert_eq!((t.value(0.0), t.moving(0.0)), (100.0, false));
        let mut t = moved(Curve::Spring(Spring::SNAP));
        let before = t;
        t.retarget(100.0, 0.1, Curve::Spring(Spring::GLIDE), PropClass::Spatial);
        assert_eq!(t, before, "the same target changes nothing");
    }

    #[test]
    fn reduce_motion_maps_by_class() {
        let c = Curve::Spring(Spring::SNAP);
        assert_eq!(PropClass::Spatial.reduced(c), Curve::Instant);
        assert_eq!(PropClass::Opacity.reduced(c), REDUCED_FADE);
        assert_eq!(PropClass::Color.reduced(Curve::Instant), Curve::Instant);
    }
}
