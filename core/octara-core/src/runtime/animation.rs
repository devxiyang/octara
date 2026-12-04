//! Carry the animation of an action through its reactive projection.

use crate::model::{
    geometry::Vec2,
    motion::{Animation, AnimationTransaction},
};
use std::cell::Cell;

thread_local! {
    static CURRENT: Cell<Option<AnimationTransaction>> = const { Cell::new(None) };
}

pub(crate) fn current() -> Option<AnimationTransaction> {
    CURRENT.get()
}

struct Restore(Option<AnimationTransaction>);

impl Drop for Restore {
    fn drop(&mut self) {
        CURRENT.set(self.0);
    }
}

pub(crate) fn scoped<R>(transaction: Option<AnimationTransaction>, action: impl FnOnce() -> R) -> R {
    let _restore = Restore(CURRENT.replace(transaction));
    action()
}

/// Animate the presentation changes caused by writes in this action.
pub fn with_animation<R>(animation: Animation, action: impl FnOnce() -> R) -> R {
    scoped(Some(AnimationTransaction { animation, velocity: None }), action)
}

/// Animate an action with a gesture's release velocity in logical pixels per second.
pub fn with_velocity<R>(animation: Animation, velocity: Vec2, action: impl FnOnce() -> R) -> R {
    scoped(Some(AnimationTransaction { animation, velocity: Some(velocity) }), action)
}

/// Resolve compositor, layout, and transition changes from this action immediately.
pub fn without_animation<R>(action: impl FnOnce() -> R) -> R {
    with_animation(Animation::none(), action)
}
