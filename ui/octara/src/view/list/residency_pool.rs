//! Active rows and a bounded LRU of detached rows.

use octara_core::model::memory::{CacheBudget, MemoryPressure};
use rustc_hash::FxHashMap;
use std::{hash::Hash, iter};

struct Parked<K, V> {
    older: Option<K>,
    newer: Option<K>,
    row: V,
}

/// The list stages tree changes when a row enters or leaves this pool.
pub(super) struct ResidencyPool<K, V> {
    active: FxHashMap<K, V>,
    parked: FxHashMap<K, Parked<K, V>>,
    oldest: Option<K>,
    newest: Option<K>,
    capacity: usize,
    budget: CacheBudget,
}

impl<K: Clone + Eq + Hash, V> ResidencyPool<K, V> {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            active: FxHashMap::default(),
            parked: FxHashMap::default(),
            oldest: None,
            newest: None,
            capacity,
            budget: CacheBudget::new(capacity, capacity, 0),
        }
    }

    pub(super) fn set_pressure(&mut self, pressure: MemoryPressure) {
        self.capacity = self.budget.limit(pressure);
    }

    pub(super) fn can_retain_parked(&self) -> bool {
        self.capacity != 0
    }

    pub(super) fn pop_oldest_over_limit(&mut self) -> Option<V> {
        if self.parked.len() <= self.capacity {
            return None;
        }
        self.take_parked(&self.oldest.clone().expect("oldest parked key"))
    }

    pub(super) fn active(&self) -> &FxHashMap<K, V> {
        &self.active
    }

    pub(super) fn active_mut(&mut self) -> &mut FxHashMap<K, V> {
        &mut self.active
    }

    pub(super) fn parked(&self) -> impl Iterator<Item = (&K, &V)> {
        let oldest = self.oldest.as_ref().and_then(|key| self.parked.get_key_value(key));
        iter::successors(oldest, |(_, entry)| entry.newer.as_ref().and_then(|next| self.parked.get_key_value(next)))
            .map(|(key, entry)| (key, &entry.row))
    }

    /// Park an active row and return the evicted row, if any, for destruction.
    pub(super) fn park(&mut self, key: &K) -> Option<(K, V)> {
        let (key, row) = self.active.remove_entry(key)?;
        if self.capacity == 0 {
            return Some((key, row));
        }

        // The linked keys make reactivation and eviction independent of pool size.
        let older = self.newest.replace(key.clone());
        if let Some(older) = &older {
            self.parked.get_mut(older).expect("newest parked key").newer = Some(key.clone());
        } else {
            self.oldest = Some(key.clone());
        }
        let previous = self.parked.insert(key, Parked { older, newer: None, row });
        debug_assert!(previous.is_none(), "row cannot be active and parked simultaneously");

        if self.parked.len() > self.capacity {
            let key = self.oldest.clone().expect("oldest parked key");
            let row = self.take_parked(&key).expect("oldest parked row");
            return Some((key, row));
        }
        None
    }

    pub(super) fn take_parked(&mut self, key: &K) -> Option<V> {
        let Parked { older, newer, row } = self.parked.remove(key)?;
        if let Some(older) = &older {
            self.parked.get_mut(older).expect("older parked key").newer = newer.clone();
        } else {
            self.oldest = newer.clone();
        }
        if let Some(newer) = newer {
            self.parked.get_mut(&newer).expect("newer parked key").older = older;
        } else {
            self.newest = older;
        }
        Some(row)
    }

    /// Remove an active or parked row for destruction, for example when its key is deleted.
    pub(super) fn remove(&mut self, key: &K) -> Option<V> {
        self.active.remove(key).or_else(|| self.take_parked(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parked_rows_reattach_with_original_values_and_evict_least_recently_parked() {
        let mut pool = ResidencyPool::new(3);
        for key in 1..=5 {
            pool.active_mut().insert(key, Box::new(key));
        }
        let row_ptr = &**pool.active().get(&2).unwrap() as *const i32;
        for key in 1..=3 {
            assert_eq!(pool.park(&key), None);
        }

        let row = pool.take_parked(&2).unwrap();
        assert_eq!(&*row as *const i32, row_ptr);
        pool.active_mut().insert(2, row);
        assert_eq!(pool.park(&2), None);
        assert_eq!(pool.park(&4), Some((1, Box::new(1))));
        assert!(!pool.active().contains_key(&1));
        assert_eq!(pool.parked().map(|(&key, _)| key).collect::<Vec<_>>(), [3, 2, 4]);
        assert_eq!(pool.remove(&4), Some(Box::new(4)));
        assert_eq!(pool.remove(&5), Some(Box::new(5)));
        assert_eq!(pool.park(&5), None);
        assert_eq!(pool.parked().map(|(&key, _)| key).collect::<Vec<_>>(), [3, 2]);
    }

    #[test]
    fn zero_capacity_evicts_immediately() {
        let mut pool = ResidencyPool::new(0);
        pool.active_mut().insert(1, "a");
        assert_eq!(pool.park(&1), Some((1, "a")));
        assert_eq!(pool.take_parked(&1), None);
        assert!(pool.active().is_empty());
    }

    #[test]
    fn critical_pressure_trims_parked_rows_and_recovery_restores_capacity() {
        let mut pool = ResidencyPool::new(2);
        for key in 0..3 {
            pool.active_mut().insert(key, key);
        }
        assert_eq!(pool.park(&0), None);
        assert_eq!(pool.park(&1), None);
        pool.set_pressure(MemoryPressure::Warning);
        assert_eq!(pool.pop_oldest_over_limit(), None);
        pool.set_pressure(MemoryPressure::Critical);
        assert_eq!(pool.pop_oldest_over_limit(), Some(0));
        assert_eq!(pool.pop_oldest_over_limit(), Some(1));
        assert_eq!(pool.pop_oldest_over_limit(), None);
        assert_eq!(pool.active().get(&2), Some(&2));
        pool.set_pressure(MemoryPressure::Normal);
        assert_eq!(pool.park(&2), None);
        assert_eq!(pool.take_parked(&2), Some(2));
    }
}
