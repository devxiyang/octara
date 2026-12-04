//! Host-independent scroll physics and per-window gesture state.

use crate::model::geometry::{Size, Vec2};
use crate::model::input::PointerId;
use crate::model::motion::{Spring, VelocityTracker};
pub use crate::model::scroll::ScrollWindow;
use crate::model::scroll::{OverscrollBehavior, ScrollAxes, ScrollPolicy, ScrollState, ScrollTrack};
use crate::runtime::engine::ScrollRange;
use crate::runtime::{ReadSignal, Signal};
use crate::tree::NodeId;
use crate::tree::arbiter::ScrollbarAxis;
use std::collections::BTreeMap;
use std::time::Duration;

pub(crate) fn exited(window: ScrollWindow, offset: Vec2, velocity: Vec2) -> bool {
    !window.contains(offset)
        || offset.x == window.min.x && velocity.x < 0.0
        || offset.x == window.max.x && velocity.x > 0.0
        || offset.y == window.min.y && velocity.y < 0.0
        || offset.y == window.max.y && velocity.y > 0.0
}

/// Connects an authored deadband to an output updated when scroll leaves that band.
#[derive(Clone, Copy, Debug)]
pub struct ScrollWindowSubscription {
    pub window: ReadSignal<ScrollWindow>,
    pub signal: Signal<ScrollState>,
}

/// Selects the parameters for the runtime's analytic scroll motion.
pub trait ScrollPhysics {
    fn bounce(&self, policy: ScrollPolicy) -> bool {
        match policy.overscroll {
            OverscrollBehavior::PlatformDefault => cfg!(any(target_os = "macos", target_os = "ios")),
            OverscrollBehavior::Bounce => true,
            OverscrollBehavior::Clamp => false,
        }
    }

    fn rubber_band_coefficient(&self) -> f32 {
        0.55
    }

    fn decay_rate_per_ms(&self) -> f64 {
        0.998
    }

    fn rebound_spring(&self) -> Spring {
        Spring::new(0.22, 0.0)
    }

    fn wheel_spring(&self, _policy: ScrollPolicy) -> Option<Spring> {
        Some(Spring::new(0.09, 0.0))
    }

    fn programmatic_spring(&self, _policy: ScrollPolicy, authored: Spring) -> Option<Spring> {
        Some(authored)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PlatformScrollPhysics;

impl ScrollPhysics for PlatformScrollPhysics {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SessionMode {
    Touch(PointerId),
    Direct,
    AwaitingMomentum(Option<Duration>),
    Momentum,
    MomentumImpact,
}

pub(crate) struct ActiveScrollSession {
    pub target: NodeId,
    pub axis_lock: Option<ScrollbarAxis>,
    pub mode: SessionMode,
    pub velocity: VelocityTracker,
}

impl ActiveScrollSession {
    pub fn new(target: NodeId, mode: SessionMode, started_at: Duration) -> Self {
        Self { target, axis_lock: None, mode, velocity: VelocityTracker::new(started_at) }
    }

    pub fn lock_delta(&mut self, delta: Vec2, axes: ScrollAxes) -> Vec2 {
        let delta = filter_axes(delta, axes);
        if self.axis_lock.is_none() {
            self.axis_lock = match axes {
                ScrollAxes::X => Some(ScrollbarAxis::Horizontal),
                ScrollAxes::Y => Some(ScrollbarAxis::Vertical),
                ScrollAxes::Both if delta.x.abs() > 1.5 * delta.y.abs() => Some(ScrollbarAxis::Horizontal),
                ScrollAxes::Both if delta.y.abs() > 1.5 * delta.x.abs() => Some(ScrollbarAxis::Vertical),
                ScrollAxes::Both => None,
            };
        }
        self.axis_lock.map_or(delta, |axis| axis.vector(axis.offset(delta)))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ThumbDrag {
    pub node: NodeId,
    pub axis: ScrollbarAxis,
    pub origin: f32,
    pub travel: f32,
    pub progress: f32,
    pub sampled_at: Duration,
    pub progress_per_second: f32,
}

impl ThumbDrag {
    pub fn move_to(&mut self, distance: f32, now: Duration, frame_interval: Duration) {
        if distance.is_finite() {
            let progress = (self.origin + distance / self.travel).clamp(0.0, 1.0);
            let mut elapsed = now.saturating_sub(self.sampled_at);
            if elapsed.is_zero() {
                elapsed = frame_interval;
            }
            if !elapsed.is_zero() {
                self.progress_per_second = (progress - self.progress) / elapsed.as_secs_f32();
            }
            self.sampled_at = now;
            self.progress = progress;
        }
    }

    pub fn velocity(self, range: ScrollRange, now: Duration) -> Vec2 {
        let speed = self.axis.offset(range.max) * self.progress_per_second;
        if speed.is_finite() && now.saturating_sub(self.sampled_at) < VelocityTracker::WINDOW {
            self.axis.vector(speed)
        } else {
            Vec2::default()
        }
    }

    pub fn offset(self, previous: Vec2, range: ScrollRange) -> Vec2 {
        let current = self.axis.offset(previous);
        add(previous, self.axis.vector(self.axis.offset(range.max) * self.progress - current))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ScheduledScroll {
    pub deadline: Duration,
    pub horizon: Duration,
    pub sampled_at: Duration,
    pub range: ScrollRange,
    pub policy: ScrollPolicy,
    pub eager: bool,
}

impl ScheduledScroll {
    pub fn set_frame_interval(&mut self, interval: Duration) {
        self.deadline =
            if self.eager && !interval.is_zero() { self.horizon.min(self.sampled_at.saturating_add(interval)) } else { self.horizon };
    }
}

pub(crate) struct ScrollEngine {
    pub physics: Box<dyn ScrollPhysics>,
    pub session: Option<ActiveScrollSession>,
    pub keyboard_drag: f32,
    pub thumb: Option<ThumbDrag>,
    pub tracks: BTreeMap<NodeId, ScheduledScroll>,
}

impl Default for ScrollEngine {
    fn default() -> Self {
        Self { physics: Box::new(PlatformScrollPhysics), session: None, keyboard_drag: 0.0, thumb: None, tracks: BTreeMap::new() }
    }
}

impl ScrollEngine {
    pub fn deadline(&self) -> Option<Duration> {
        self.tracks
            .values()
            .map(|track| track.deadline)
            .chain(self.session.as_ref().and_then(|session| match session.mode {
                SessionMode::AwaitingMomentum(deadline) => deadline,
                _ => None,
            }))
            .min()
    }
}

pub(crate) fn filter_axes(delta: Vec2, axes: ScrollAxes) -> Vec2 {
    Vec2::new(
        if axes != ScrollAxes::Y && delta.x.is_finite() { delta.x } else { 0.0 },
        if axes != ScrollAxes::X && delta.y.is_finite() { delta.y } else { 0.0 },
    )
}

pub(crate) fn add(a: Vec2, b: Vec2) -> Vec2 {
    Vec2::new(a.x + b.x, a.y + b.y)
}

pub(crate) fn sub(a: Vec2, b: Vec2) -> Vec2 {
    Vec2::new(a.x - b.x, a.y - b.y)
}

fn band(distance: f32, extent: f32, c: f32) -> f32 {
    if extent <= 0.0 || c <= 0.0 {
        return 0.0;
    }
    (extent / (1.0 + extent / (c * distance.abs()))).copysign(distance)
}

fn unband(displacement: f32, extent: f32, c: f32) -> f32 {
    if extent <= 0.0 || c <= 0.0 {
        return 0.0;
    }
    displacement / (c * (1.0 - displacement.abs() / extent).max(f32::EPSILON))
}

pub(crate) fn release_drag(offset: Vec2, overscroll: Vec2, delta: Vec2, range: ScrollRange, viewport: Size, c: f32) -> (Vec2, Vec2, Vec2) {
    fn axis(offset: f32, overscroll: f32, delta: f32, max: f32, viewport: f32, c: f32) -> (f32, f32, f32) {
        let raw = unband(overscroll, viewport, c);
        let released = if raw * delta < 0.0 { delta.signum() * delta.abs().min(raw.abs()) } else { 0.0 };
        let desired = offset + (delta - released);
        let bounded = desired.clamp(0.0, max.max(0.0));
        let used = if bounded == desired { delta } else { bounded - offset + released };
        (bounded, if released == 0.0 { overscroll } else { band(raw + released, viewport, c) }, used)
    }
    let (x, over_x, used_x) = axis(offset.x, overscroll.x, delta.x, range.max.x, viewport.width, c);
    let (y, over_y, used_y) = axis(offset.y, overscroll.y, delta.y, range.max.y, viewport.height, c);
    (Vec2::new(x, y), Vec2::new(over_x, over_y), Vec2::new(used_x, used_y))
}

pub(crate) fn stretch(overscroll: Vec2, delta: Vec2, viewport: Size, c: f32) -> Vec2 {
    let axis = |over, delta, extent| band(unband(over, extent, c) + delta, extent, c);
    Vec2::new(axis(overscroll.x, delta.x, viewport.width), axis(overscroll.y, delta.y, viewport.height))
}

pub(crate) fn spring(origin: Vec2, target: Vec2, velocity: Vec2, params: Spring, start_s: f64) -> ScrollTrack {
    ScrollTrack::Spring { origin, target, velocity, params, start_s }
}
