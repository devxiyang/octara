//! App-owned registry for cache eviction across mounted windows and workers.

use crate::model::memory::{CachePriority, CacheTrim, ManagedCache, MemoryPressure};
use std::sync::{Arc, Mutex, Weak};

type Cache = Weak<dyn ManagedCache>;

#[derive(Clone, Copy)]
pub(crate) struct PressureSignal(pub(crate) crate::runtime::ReadSignal<MemoryPressure>);

/// Weakly registers cache owners in deterministic, priority-first order.
#[derive(Default)]
pub struct CacheCoordinator {
    tiers: Mutex<[Arc<[Cache]>; CachePriority::ALL.len()]>,
}

impl CacheCoordinator {
    pub fn register<C: ManagedCache + 'static>(&self, owner: &Arc<C>) {
        let priority = owner.priority();
        let owner = Arc::downgrade(owner) as Cache;
        let mut tiers = self.tiers.lock().expect("memory cache registry");
        let tier = &mut tiers[priority as usize];
        if !tier.iter().any(|cache| cache.ptr_eq(&owner)) {
            *tier = tier.iter().filter(|cache| cache.strong_count() > 0).cloned().chain(Some(owner)).collect();
        }
    }

    pub(crate) fn trim(&self, pressure: MemoryPressure, realtime: bool, defer_drop: Option<&dyn Fn(Box<dyn Send>)>) {
        let mut trim = CacheTrim::new(pressure, realtime);
        if let Some(defer_drop) = defer_drop {
            trim = trim.with_drop_handler(defer_drop);
        }
        let tiers = self.tiers.lock().expect("memory cache registry").clone();
        for cache in tiers.iter().flat_map(|tier| tier.iter()).filter_map(Weak::upgrade) {
            if trim.exhausted() {
                return;
            }
            cache.trim(&mut trim);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{memory::CacheBudget, system::SystemEvent};
    use crate::runtime::AppRuntime;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    struct CacheProbe {
        tier: CachePriority,
        budget: CacheBudget,
        entries: AtomicUsize,
        order: Arc<Mutex<Vec<CachePriority>>>,
    }

    impl ManagedCache for CacheProbe {
        fn priority(&self) -> CachePriority {
            self.tier
        }

        fn trim(&self, trim: &mut CacheTrim<'_>) {
            while self.entries.load(Relaxed) > self.budget.limit(trim.pressure()) && trim.step() {
                self.entries.fetch_sub(1, Relaxed);
                self.order.lock().unwrap().push(self.tier);
            }
        }
    }

    #[test]
    fn virtual_clock_visits_priority_tiers_and_recovers_capacity() {
        let mut app = AppRuntime::with_namespace([4, 9], |_, _| unreachable!("this application has no windows"));
        let order = Arc::new(Mutex::new(Vec::new()));
        let cache =
            |tier| Arc::new(CacheProbe { tier, budget: CacheBudget::reclaimable(4), entries: AtomicUsize::new(4), order: order.clone() });
        let shapes = cache(CachePriority::Shapes);
        let docs = cache(CachePriority::Documents);
        let plans = cache(CachePriority::ChunkPlans);
        for probe in [&shapes, &docs, &plans, &plans] {
            app.cache_coordinator().register(probe);
        }
        let expected = [CachePriority::ChunkPlans, CachePriority::Documents, CachePriority::Shapes]
            .into_iter()
            .flat_map(|tier| [tier; 2])
            .collect::<Vec<_>>();
        for pressure in [MemoryPressure::Warning, MemoryPressure::Critical, MemoryPressure::Normal] {
            assert!(app.dispatch_system(None, SystemEvent::MemoryPressure(pressure)).unwrap().handled);
            assert_eq!(app.memory_pressure(), pressure);
            let evictions = std::mem::take(&mut *order.lock().unwrap());
            if pressure == MemoryPressure::Normal {
                plans.entries.store(4, Relaxed);
                app.settle().unwrap();
                assert_eq!(plans.entries.load(Relaxed), 4);
                assert!(evictions.is_empty());
            } else {
                assert_eq!(evictions, expected);
                assert_eq!(plans.entries.load(Relaxed), plans.budget.limit(pressure));
            }
        }
    }

    #[test]
    fn normal_pass_has_one_shared_step_allowance() {
        let mut app = AppRuntime::with_namespace([4, 11], |_, _| unreachable!("this application has no windows"));
        let order = Arc::new(Mutex::new(Vec::new()));
        let cache =
            |tier| Arc::new(CacheProbe { tier, budget: CacheBudget::reclaimable(0), entries: AtomicUsize::new(40), order: order.clone() });
        let plans = cache(CachePriority::ChunkPlans);
        let docs = cache(CachePriority::Documents);
        app.cache_coordinator().register(&plans);
        app.cache_coordinator().register(&docs);
        app.settle().unwrap();
        assert_eq!(plans.entries.load(Relaxed), 40 - CacheTrim::NORMAL_STEPS);
        assert_eq!(docs.entries.load(Relaxed), 40);
        assert_eq!(order.lock().unwrap().len(), CacheTrim::NORMAL_STEPS);
    }
}
