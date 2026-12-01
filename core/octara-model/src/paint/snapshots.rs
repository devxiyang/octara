//! Reusable storage for immutable frame snapshots.

use std::sync::Arc;

const MAX_SLOTS: usize = 128;

/// Reuses an allocation after the last frame consumer releases it.
///
/// Weak observers also pin the allocation so an old identity cannot resolve
/// to a newer snapshot. The pool retains a bounded number of recent snapshots.
#[doc(hidden)]
pub struct SnapshotPool<T: ?Sized> {
    slots: Vec<Arc<T>>,
    evict: usize,
}

impl<T: ?Sized> Default for SnapshotPool<T> {
    fn default() -> Self {
        Self { slots: Vec::new(), evict: 0 }
    }
}

impl<T: ?Sized> SnapshotPool<T> {
    fn retain(&mut self, snapshot: Arc<T>) -> Arc<T> {
        if self.slots.len() == MAX_SLOTS {
            self.slots[self.evict] = snapshot.clone();
            self.evict = (self.evict + 1) % MAX_SLOTS;
        } else {
            self.slots.push(snapshot.clone());
        }
        snapshot
    }
}

impl<T> SnapshotPool<T> {
    pub fn store(&mut self, value: T) -> Arc<T> {
        for slot in self.slots.iter_mut().rev() {
            if let Some(available) = Arc::get_mut(slot) {
                *available = value;
                return slot.clone();
            }
        }
        self.retain(Arc::new(value))
    }
}

impl<T> SnapshotPool<[T]> {
    pub fn store_slice(&mut self, values: impl ExactSizeIterator<Item = T>) -> Arc<[T]> {
        let len = values.len();
        for slot in self.slots.iter_mut().rev().filter(|slot| slot.len() == len) {
            if let Some(available) = Arc::get_mut(slot) {
                for (entry, value) in available.iter_mut().zip(values) {
                    *entry = value;
                }
                return slot.clone();
            }
        }
        self.retain(values.collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_reuse_released_slots_and_preserve_observed_identity() {
        let mut pool = SnapshotPool::default();
        let first = pool.store(10);
        let address = Arc::as_ptr(&first).addr();
        let weak = Arc::downgrade(&first);
        drop(first);
        let second = pool.store(20);
        assert_ne!(Arc::as_ptr(&second).addr(), address);
        assert_eq!(weak.upgrade().as_deref(), Some(&10));
        drop(weak);
        let third = pool.store(30);
        assert_eq!(Arc::as_ptr(&third).addr(), address);
        assert_eq!(*second, 20);
        assert_eq!(*third, 30);
    }
}
