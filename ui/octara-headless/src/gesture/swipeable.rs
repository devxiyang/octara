//! Direct dragging and velocity-aware spring settling along a single axis.

use octara::prelude::*;

const RELEASE_PROJECTION_SECONDS: f64 = 0.14;

/// The physical direction of increasing detents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwipeDirection {
    Left,
    Right,
    Up,
    Down,
}

impl SwipeDirection {
    fn vector(self) -> Vec2 {
        match self {
            Self::Left => Vec2::new(-1.0, 0.0),
            Self::Right => Vec2::new(1.0, 0.0),
            Self::Up => Vec2::new(0.0, -1.0),
            Self::Down => Vec2::new(0.0, 1.0),
        }
    }

    fn project(self, value: Vec2) -> f64 {
        let axis = self.vector();
        f64::from(axis.x) * f64::from(value.x) + f64::from(axis.y) * f64::from(value.y)
    }
}

/// Scope-owned swipe state for panels and rows with discrete resting positions.
#[derive(Clone, Copy)]
pub struct Swipeable {
    direction: SwipeDirection,
    detents: Signal<Box<[f32]>>,
    detent: Signal<usize>,
    track: Signal<Track>,
    drag_origin: Signal<Option<f64>>,
    preferences: ReadSignal<SystemPreferences>,
    snap_fraction: f64,
}

impl Swipeable {
    /// `detents` are strictly increasing, finite offsets in logical pixels.
    pub fn new(build: &mut BuildCx<'_>, direction: SwipeDirection, detents: impl Into<Box<[f32]>>, initial: usize) -> Self {
        let detents = detents.into();
        assert!(initial < detents.len(), "initial swipe detent must exist");
        assert!(
            detents.iter().all(|offset| offset.is_finite()) && detents.windows(2).all(|pair| pair[0] < pair[1]),
            "swipe detents must be finite and strictly increasing"
        );
        let track = build.signal(Track::new(f64::from(detents[initial])));
        let state = Self {
            direction,
            detents: build.signal(detents),
            detent: build.signal(initial),
            track,
            drag_origin: build.signal(None),
            preferences: build.system_preferences(),
            snap_fraction: 0.5,
        };
        build.watch(
            move |read| read.get(state.preferences).reduced_motion,
            move |write, &reduced, _| {
                let track = write.get(track);
                if reduced && track.moving(write.now().as_secs_f64()) {
                    write.set(state.track, Track::new(track.target()));
                }
            },
        );
        state
    }

    /// Sets where to switch between adjacent detents, as a fraction from the lower offset.
    pub fn snap_fraction(mut self, fraction: f32) -> Self {
        assert!(fraction.is_finite() && (0.0..=1.0).contains(&fraction), "swipe snap fraction must be in [0, 1]");
        self.snap_fraction = f64::from(fraction);
        self
    }

    /// The current resting detent, or the detent a spring is moving toward.
    pub fn detent(self, read: &mut ReadCx<'_>) -> usize {
        read.get(self.detent)
    }

    /// The compositor track for an element following this swipe.
    pub fn translation(self, read: &mut ReadCx<'_>) -> TranslationTrack {
        TranslationTrack { direction: self.direction.vector(), distance: read.get(self.track) }
    }

    pub fn surface<C>(self, element: El<C>) -> El<C> {
        element.translation_track(move |read: &mut ReadCx<'_>| Some(self.translation(read)))
    }

    /// Attaches swipe gestures and settles to the projected detent on release.
    pub fn handle<C>(self, element: El<C>) -> El<C> {
        element.on_drag(move |write, drag| {
            if let Some((detent, velocity)) = self.update_drag(write, drag) {
                self.settle(write, detent, Some(velocity));
            }
        })
    }

    /// Moves to a detent while preserving the velocity of any running spring.
    pub fn snap_to(self, write: &mut WriteCx<'_>, detent: usize) {
        self.settle(write, detent, None);
    }

    pub(crate) fn jump_to(self, write: &mut WriteCx<'_>, detent: usize) {
        let target = write.with(self.detents, |detents| f64::from(detents[detent]));
        write.set_if_changed(self.detent, detent);
        write.set_if_changed(self.drag_origin, None);
        write.set_if_changed(self.track, Track::new(target));
    }

    pub(crate) fn set_final_detent(self, write: &mut WriteCx<'_>, offset: f32) -> bool {
        write.mutate(self.detents, |detents| {
            let last = detents.len() - 1;
            if offset.is_finite() && last > 0 && offset > detents[last - 1] && detents[last] != offset {
                detents[last] = offset;
                return true;
            }
            false
        })
    }

    pub(crate) fn settle(self, write: &mut WriteCx<'_>, detent: usize, velocity: Option<f64>) -> Track {
        let target = write.with(self.detents, |detents| f64::from(detents[detent]));
        let now = write.now().as_secs_f64();
        let reduced = write.get(self.preferences).reduced_motion;
        let curve = MotionToken::Smooth.resolve(1.0, reduced, false).layout;
        let mut track = write.get(self.track);
        write.set_if_changed(self.detent, detent);
        write.set_if_changed(self.drag_origin, None);
        if reduced {
            track.set(target);
        } else if let Some(velocity) = velocity {
            track.retarget_with_velocity(target, velocity, now, curve, PropClass::Spatial);
        } else {
            track.retarget(target, now, curve, PropClass::Spatial);
        }
        write.set_if_changed(self.track, track);
        track
    }

    // The panel may decline the suggested detent when its controlled open binding rejects a close.
    pub(crate) fn update_drag(self, write: &mut WriteCx<'_>, drag: DragEvent) -> Option<(usize, f64)> {
        let offset = self.direction.project(drag.displacement);
        if drag.phase == DragPhase::Start {
            let cross = self.direction.project(Vec2::new(drag.displacement.y, drag.displacement.x));
            if !offset.is_finite() || offset.abs() < cross.abs() {
                return None;
            }
            let current = write.get(self.track).value(write.now().as_secs_f64());
            write.set(self.drag_origin, Some(current));
        }
        let origin = write.get(self.drag_origin)?;
        if drag.phase == DragPhase::Cancel {
            let detent = write.get(self.detent);
            self.settle(write, detent, Some(0.0));
            return None;
        }
        let raw = if offset.is_finite() { origin + offset } else { write.get(self.track).target() };
        let (distance, slope) = write.with(self.detents, |detents| {
            let min = f64::from(detents[0]);
            let max = f64::from(detents[detents.len() - 1]);
            // A new gesture can grab a spring beyond its outer detent without jumping.
            let bounded = raw.clamp(min.min(origin), max.max(origin));
            let excess = raw - bounded;
            if excess == 0.0 {
                (bounded, 1.0)
            } else {
                let scale = 1.0 + 0.55 * excess.abs() / (max - min).max(48.0);
                (bounded + 0.55 * excess / scale, 0.55 / scale.powi(2))
            }
        });
        write.set_if_changed(self.track, Track::new(distance));
        if drag.phase != DragPhase::End {
            return None;
        }

        let velocity = self.direction.project(drag.velocity);
        let velocity = if velocity.is_finite() { velocity * slope } else { 0.0 };
        let projected = distance + velocity * RELEASE_PROJECTION_SECONDS;
        let detent = write.with(self.detents, |detents| {
            detents
                .windows(2)
                .take_while(|pair| {
                    let lower = f64::from(pair[0]);
                    projected >= lower + (f64::from(pair[1]) - lower) * self.snap_fraction
                })
                .count()
        });
        Some((detent, velocity))
    }
}
