use std::{
    hash::Hash,
    marker::PhantomData,
    panic::{self, AssertUnwindSafe},
};

use super::{ReactiveWorld, ScopeId};
use crate::runtime::cx::{BuildCx, ReadCx, WriteCx};
use crate::runtime::window::MountCx;

slotmap::new_key_type! {
    pub(super) struct StateKey;
}

pub(super) struct StateSlot {
    bucket: u16,
    index: u32,
}

/// Internal, untracked storage for one scope's view machinery.
#[doc(hidden)]
pub struct ScopedState<T> {
    runtime: u32,
    key: StateKey,
    value: PhantomData<fn(T) -> T>,
}

impl<T> Copy for ScopedState<T> {}

impl<T> Clone for ScopedState<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> PartialEq for ScopedState<T> {
    fn eq(&self, other: &Self) -> bool {
        self.runtime == other.runtime && self.key == other.key
    }
}

impl<T> Eq for ScopedState<T> {}

impl<T> Hash for ScopedState<T> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.runtime.hash(state);
        self.key.hash(state);
    }
}

impl ReactiveWorld {
    pub(crate) fn alloc_scoped_state<T: 'static>(&mut self, scope: ScopeId, value: T) -> ScopedState<T> {
        self.check_scope(scope);
        let (bucket, index) = self.slabs.insert(0, Some(value));
        let key = self.scoped_state.insert(StateSlot { bucket, index });
        self.scopes[scope.index as usize].state_keys.push(key);
        ScopedState { runtime: self.runtime.identity(), key, value: PhantomData }
    }

    // The slot-map key validates the generation before addressing a typed slab.
    fn scoped_slot<T>(&self, handle: ScopedState<T>) -> Option<&StateSlot> {
        (handle.runtime == self.runtime.identity()).then(|| self.scoped_state.get(handle.key)).flatten()
    }

    pub(crate) fn scoped_state<T: 'static>(&self, handle: ScopedState<T>) -> Option<&T> {
        let slot = self.scoped_slot(handle)?;
        self.slabs.get_optional(slot.bucket, slot.index, 0)
    }

    fn scoped_state_cell<T: 'static>(&mut self, handle: ScopedState<T>) -> Option<&mut Option<T>> {
        let &StateSlot { bucket, index } = self.scoped_slot(handle)?;
        Some(self.slabs.get_mut(bucket, index, 0))
    }

    pub(crate) fn scoped_state_mut<T: 'static>(&mut self, handle: ScopedState<T>) -> Option<&mut T> {
        self.scoped_state_cell(handle)?.as_mut()
    }

    pub(super) fn retire_scoped_state(&mut self, key: StateKey) {
        let StateSlot { bucket, index } = self.scoped_state.remove(key).expect("registered scoped state");
        self.slabs.discard(bucket, index, 0);
    }
}

impl BuildCx<'_> {
    #[doc(hidden)]
    pub fn alloc_scoped_state<T: 'static>(&mut self, value: T) -> ScopedState<T> {
        self.world.alloc_scoped_state(self.scope, value)
    }
}

impl MountCx<'_> {
    #[doc(hidden)]
    pub fn alloc_scoped_state<T: 'static>(&mut self, value: T) -> ScopedState<T> {
        self.world.alloc_scoped_state(self.scope, value)
    }
}

macro_rules! scoped_state_access {
    ($cx:ident) => {
        impl $cx<'_> {
            #[doc(hidden)]
            pub fn scoped_state<T: 'static>(&self, handle: ScopedState<T>) -> Option<&T> {
                self.world.scoped_state(handle)
            }

            #[doc(hidden)]
            pub fn scoped_state_mut<T: 'static>(&mut self, handle: ScopedState<T>) -> Option<&mut T> {
                self.world.scoped_state_mut(handle)
            }
        }
    };
}

scoped_state_access!(ReadCx);
scoped_state_access!(WriteCx);
scoped_state_access!(MountCx);

macro_rules! with_scoped_state {
    ($cx:ident) => {
        impl $cx<'_> {
            /// Temporarily lends internal state alongside the rest of the context.
            #[doc(hidden)]
            pub fn with_scoped_state<T: 'static, R>(
                &mut self,
                handle: ScopedState<T>,
                f: impl FnOnce(&mut Self, &mut T) -> R,
            ) -> Option<R> {
                let mut value = self.world.scoped_state_cell(handle)?.take()?;
                let result = panic::catch_unwind(AssertUnwindSafe(|| f(self, &mut value)));
                if let Some(slot) = self.world.scoped_state_cell(handle) {
                    *slot = Some(value);
                }
                match result {
                    Ok(value) => Some(value),
                    Err(payload) => panic::resume_unwind(payload),
                }
            }
        }
    };
}

with_scoped_state!(ReadCx);
with_scoped_state!(WriteCx);
with_scoped_state!(MountCx);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_state_survives_panics_until_cleanup_finishes() {
        let mut world = ReactiveWorld::new();
        let parent = world.root_scope();
        let scope = world.new_scope(parent);
        let mut build = world.build(scope, None);
        let state = build.alloc_scoped_state(String::from("mounted"));
        build.on_cleanup(move |cleanup| {
            cleanup.read(|read| assert_eq!(read.scoped_state(state).map(String::as_str), Some("updated")));
        });
        build.on_cleanup(|_| panic!("cleanup panic"));

        let outcome = panic::catch_unwind(AssertUnwindSafe(|| {
            world.read().with_scoped_state(state, |read, value| {
                assert!(read.scoped_state(state).is_none());
                *value = "updated".into();
                panic!("state user panic");
            });
        }));
        assert!(outcome.is_err());
        assert_eq!(world.scoped_state(state).map(String::as_str), Some("updated"));

        let outcome = panic::catch_unwind(AssertUnwindSafe(|| world.dispose(scope)));
        assert!(outcome.is_err());
        assert!(world.scoped_state(state).is_some());
        world.dispose(scope);
        assert!(world.scoped_state(state).is_none());

        let next_scope = world.new_scope(parent);
        let replacement = world.build(next_scope, None).alloc_scoped_state(String::from("replacement"));
        assert_ne!(replacement.key, state.key);
        assert!(world.scoped_state(state).is_none());
        assert_eq!(world.scoped_state(replacement).map(String::as_str), Some("replacement"));

        let mut other = ReactiveWorld::new();
        let foreign = other.build(other.root_scope(), None).alloc_scoped_state(String::from("foreign"));
        assert!(world.scoped_state(foreign).is_none());
    }
}
