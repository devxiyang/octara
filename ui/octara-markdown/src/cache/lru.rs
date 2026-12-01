use octara::{CacheBudget, CacheTrim};
use std::collections::HashMap;
use std::hash::Hash;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Arc, Mutex, OnceLock};

/// The mutex protects lookup and recency only. Each in-flight key has its own initialization
/// cell, so unrelated keys can compute together and eviction never interrupts a computation.
pub(super) struct Lru<K, V> {
    budget: CacheBudget,
    state: Mutex<State<K, V>>,
}

type Flight<V> = Arc<OnceLock<Result<V, ()>>>;

struct State<K, V> {
    limit: usize,
    ready: HashMap<Arc<K>, Entry<K, V>>,
    in_flight: HashMap<Arc<K>, Flight<V>>,
    oldest: Option<Arc<K>>,
    newest: Option<Arc<K>>,
}

struct Entry<K, V> {
    previous: Option<Arc<K>>,
    next: Option<Arc<K>>,
    value: V,
}

impl<K: Eq + Hash, V: Clone> Lru<K, V> {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            budget: CacheBudget::reclaimable(capacity),
            state: Mutex::new(State { limit: capacity, ready: HashMap::new(), in_flight: HashMap::new(), oldest: None, newest: None }),
        }
    }

    pub(super) fn get(&self, key: &K) -> Option<V> {
        let mut state = self.state.lock().expect("document cache");
        let (key, entry) = state.remove(key)?;
        let value = entry.value.clone();
        state.push(key, entry.value);
        Some(value)
    }

    pub(super) fn get_or_insert(&self, key: K, load: impl FnOnce() -> V) -> (V, bool) {
        let key = Arc::new(key);
        let mut load = Some(load);
        loop {
            let flight = {
                let mut state = self.state.lock().expect("document cache");
                if let Some((canonical, entry)) = state.remove(&key) {
                    let value = entry.value.clone();
                    state.push(canonical, entry.value);
                    return (value, true);
                }
                state.in_flight.entry(key.clone()).or_default().clone()
            };

            let mut panic = None;
            let result = flight.get_or_init(|| {
                catch_unwind(AssertUnwindSafe(|| load.take().expect("unused cache initializer")())).map_err(|payload| {
                    panic = Some(payload);
                })
            });
            {
                let mut state = self.state.lock().expect("document cache");
                if state.in_flight.get(&key).is_some_and(|current| Arc::ptr_eq(current, &flight)) {
                    state.in_flight.remove(&key);
                    if let Ok(value) = result {
                        state.insert(key.clone(), value.clone());
                    }
                }
            }
            if let Some(payload) = panic {
                resume_unwind(payload);
            }
            if let Ok(value) = result {
                return (value.clone(), load.is_some());
            }
            // A panicking initializer releases the key so a waiting caller can retry it.
        }
    }

    pub(super) fn insert(&self, key: K, value: V) {
        let mut state = self.state.lock().expect("document cache");
        if !state.in_flight.contains_key(&key) && !state.ready.contains_key(&key) {
            state.insert(Arc::new(key), value);
        }
    }
}

impl<K: Eq + Hash + Send + Sync + 'static, V: Send + 'static> Lru<K, V> {
    pub(super) fn trim(&self, trim: &mut CacheTrim<'_>) {
        let limit = self.budget.limit(trim.pressure());
        loop {
            let retired = {
                let mut state = self.state.lock().expect("document cache");
                state.limit = limit;
                if state.ready.len() <= limit || !trim.step() {
                    return;
                }
                state.pop_front()
            };
            trim.defer_drop(retired);
        }
    }
}

impl<K: Eq + Hash, V> State<K, V> {
    fn insert(&mut self, key: Arc<K>, value: V) {
        if self.limit == 0 {
            return;
        }
        if self.ready.len() >= self.limit {
            self.pop_front();
        }
        self.push(key, value);
    }

    fn pop_front(&mut self) -> Option<(Arc<K>, Entry<K, V>)> {
        let oldest = self.oldest.clone()?;
        self.remove(oldest.as_ref())
    }

    fn remove(&mut self, key: &K) -> Option<(Arc<K>, Entry<K, V>)> {
        let (canonical, entry) = self.ready.remove_entry(key)?;
        if let Some(previous) = &entry.previous {
            self.ready.get_mut(previous).expect("previous document entry").next = entry.next.clone();
        } else {
            self.oldest = entry.next.clone();
        }
        if let Some(next) = &entry.next {
            self.ready.get_mut(next).expect("next document entry").previous = entry.previous.clone();
        } else {
            self.newest = entry.previous.clone();
        }
        Some((canonical, entry))
    }

    fn push(&mut self, key: Arc<K>, value: V) {
        let previous = self.newest.replace(key.clone());
        if let Some(previous) = &previous {
            self.ready.get_mut(previous).expect("newest document entry").next = Some(key.clone());
        } else {
            self.oldest = Some(key.clone());
        }
        self.ready.insert(key, Entry { previous, next: None, value });
    }
}
