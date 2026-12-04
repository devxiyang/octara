//! Analytic motion tracks that can be sampled at any frame time.
//!
//! Retargeting starts a new segment from the current position and velocity, keeping motion
//! continuous. Each segment computes its rest time independently of frame cadence.

use crate::model::geometry::Vec2;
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

mod animation;
pub use animation::*;

mod transition;
pub use transition::*;

#[doc(hidden)]
pub mod affine;
