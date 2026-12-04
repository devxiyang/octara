//! Independent insertion and removal poses for mounted content.

use super::Animation;
use crate::model::{
    geometry::{Edge, Point, Rect, Side, Vec2},
    style::{LayoutLength, Transform3D, TransformOrigin},
};
use std::{ops::RangeInclusive, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TransitionOffset {
    None,
    TowardAnchor(f32),
    FromEdge(Edge, f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransitionPhase {
    pub animation: Animation,
    pub scale: f32,
    pub offset: TransitionOffset,
}

impl TransitionPhase {
    pub const fn new(animation: Animation, scale: f32, offset: TransitionOffset) -> Self {
        Self { animation, scale, offset }
    }

    pub fn transform(self, progress: f32, bounds: Rect, anchor: Option<(Rect, Side)>, rtl: bool) -> Transform3D {
        let (origin, direction) = match anchor {
            Some((target, side)) => {
                let x = (target.x + target.w * 0.5 - bounds.x).clamp(0.0, bounds.w);
                let y = (target.y + target.h * 0.5 - bounds.y).clamp(0.0, bounds.h);
                match side {
                    Side::Top => (Point::new(x, bounds.h), [0.0, 1.0]),
                    Side::Bottom => (Point::new(x, 0.0), [0.0, -1.0]),
                    Side::Left => (Point::new(bounds.w, y), [1.0, 0.0]),
                    Side::Right => (Point::new(0.0, y), [-1.0, 0.0]),
                }
            }
            None => (Point::new(bounds.w * 0.5, bounds.h * 0.5), [0.0, 0.0]),
        };
        let [x, y] = match self.offset {
            TransitionOffset::None => [0.0, 0.0],
            TransitionOffset::TowardAnchor(distance) => direction.map(|axis| axis * distance),
            TransitionOffset::FromEdge(edge, fraction) => match edge {
                Edge::Top => [0.0, -bounds.h * fraction],
                Edge::Bottom => [0.0, bounds.h * fraction],
                Edge::Leading if !rtl => [-bounds.w * fraction, 0.0],
                Edge::Trailing if rtl => [-bounds.w * fraction, 0.0],
                _ => [bounds.w * fraction, 0.0],
            },
        };
        let scale = 1.0 + progress * (self.scale - 1.0);
        Transform3D::default()
            .origin(TransformOrigin { x: LayoutLength::Px(origin.x), y: LayoutLength::Px(origin.y), z: 0.0 })
            .translate(x * progress, y * progress, 0.0)
            .scale(scale, scale, 1.0)
    }

    /// Projects a release velocity onto this phase's translation in progress per second.
    pub fn progress_velocity(self, bounds: Rect, anchor: Option<(Rect, Side)>, rtl: bool, velocity: Vec2) -> Option<f64> {
        let [x, y, _] = self.transform(1.0, bounds, anchor, rtl).translation;
        let distance_squared = x.mul_add(x, y * y);
        (distance_squared > 0.0)
            .then(|| f64::from(x.mul_add(velocity.x, y * velocity.y) / distance_squared))
            .filter(|velocity| velocity.is_finite())
    }
}

/// A shared geometry identity within an authoring scope.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct GeometryMatch {
    pub scope: [u64; 2],
    pub id: &'static str,
}

/// A node's insertion and removal motion.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transition {
    pub insert: TransitionPhase,
    pub remove: TransitionPhase,
}

impl Transition {
    pub const fn asymmetric(insert: TransitionPhase, remove: TransitionPhase) -> Self {
        Self { insert, remove }
    }

    pub const fn popover() -> Self {
        Self::asymmetric(
            TransitionPhase::new(Animation::snappy(), 0.94, TransitionOffset::TowardAnchor(4.0)),
            TransitionPhase::new(Animation::ease_out(0.13), 0.96, TransitionOffset::None),
        )
    }

    pub const fn menu() -> Self {
        Self::asymmetric(
            TransitionPhase::new(Animation::ease_out(0.12), 0.97, TransitionOffset::None),
            TransitionPhase::new(Animation::ease_out(0.10), 1.0, TransitionOffset::None),
        )
    }

    pub const fn dialog() -> Self {
        Self::asymmetric(
            TransitionPhase::new(Animation::spring(0.24, 0.0), 0.96, TransitionOffset::None),
            TransitionPhase::new(Animation::ease_out(0.13), 0.97, TransitionOffset::None),
        )
    }

    pub const fn sheet(edge: Edge) -> Self {
        let offset = TransitionOffset::FromEdge(edge, 1.0);
        Self::asymmetric(
            TransitionPhase::new(Animation::smooth(), 1.0, offset),
            TransitionPhase::new(Animation::ease_out(0.20), 1.0, offset),
        )
    }

    pub const fn toast() -> Self {
        Self::asymmetric(
            TransitionPhase::new(Animation::spring(0.28, 0.12), 1.0, TransitionOffset::FromEdge(Edge::Bottom, 0.20)),
            TransitionPhase::new(Animation::ease_out(0.14), 1.0, TransitionOffset::FromEdge(Edge::Bottom, 0.10)),
        )
    }

    pub const fn fade() -> Self {
        Self::asymmetric(
            TransitionPhase::new(Animation::fade(0.14), 1.0, TransitionOffset::None),
            TransitionPhase::new(Animation::ease_out(0.13), 1.0, TransitionOffset::None),
        )
    }

    pub const fn scale(scale: f32) -> Self {
        Self::asymmetric(
            TransitionPhase::new(Animation::snappy(), scale, TransitionOffset::None),
            TransitionPhase::new(Animation::ease_out(0.13), scale, TransitionOffset::None),
        )
    }

    pub const fn slide(edge: Edge) -> Self {
        Self::sheet(edge)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PeriodicMotion {
    Pulse { start: f32, end: f32, period: Duration },
    Spin { period: Duration },
}

impl PeriodicMotion {
    pub fn pulse(range: RangeInclusive<f32>, period: Duration) -> Self {
        let (start, end) = range.into_inner();
        Self::Pulse { start, end, period }
    }

    pub fn sample(self, elapsed: Duration) -> Option<(f32, f32)> {
        let period = match self {
            Self::Pulse { period, .. } | Self::Spin { period } => period,
        };
        if period.is_zero() {
            return None;
        }
        let phase = (elapsed.as_secs_f64() / period.as_secs_f64()).fract() as f32;
        match self {
            Self::Pulse { start, end, .. } if start.is_finite() && end.is_finite() && start != end => {
                let step = (1.0 - (phase * std::f32::consts::TAU).cos()) * 0.5;
                Some(((end - start).mul_add(step, start).clamp(0.0, 1.0), 0.0))
            }
            Self::Pulse { .. } => None,
            Self::Spin { .. } => Some((1.0, phase * 360.0)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_downward_toast_release_starts_its_exit_with_gesture_speed() {
        let bounds = Rect::new(0.0, 0.0, 320.0, 80.0);
        let phase = Transition::toast().remove;
        let velocity = phase.progress_velocity(bounds, None, false, Vec2::new(0.0, 120.0));
        assert_eq!(velocity, Some(15.0));
        assert_eq!(phase.progress_velocity(bounds, None, true, Vec2::new(0.0, 120.0)), velocity);
    }
}
