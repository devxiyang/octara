//! Byte-bounded LRU storage for original and scaled media.
#![allow(clippy::mutable_key_type, reason = "cached source keys use stable image identity")]

use super::{LoadedMedia, schedule::JobKey};
use crate::model::{
    image::{ImageSource, MediaAsset},
    memory::{CacheBudget, CachePriority, CacheTrim, ManagedCache, MemoryPressure},
};
use rustc_hash::FxHashMap;
use std::{collections::BTreeMap, sync::Mutex, time::Duration};

const MIB: usize = 1024 * 1024;
const ORIGINALS: CacheBudget = CacheBudget::reclaimable(20 * MIB);
const VARIANTS: CacheBudget = CacheBudget::reclaimable(30 * MIB);
const ADMISSION_EVICTIONS: usize = 8;

struct Entry {
    asset: LoadedMedia,
    weight: usize,
    touch: u64,
    expires: Option<Duration>,
}

#[derive(Default)]
struct Lru {
    entries: FxHashMap<JobKey, Entry>,
    by_touch: BTreeMap<u64, JobKey>,
    bytes: usize,
    clock: u64,
}

impl Lru {
    fn next_touch(&mut self, key: &JobKey) -> u64 {
        self.clock = self.clock.checked_add(1).expect("asset cache clock exhausted");
        self.by_touch.insert(self.clock, key.clone());
        self.clock
    }

    fn get(&mut self, key: &JobKey, now: Duration) -> Option<LoadedMedia> {
        let entry = self.entries.get(key)?;
        if entry.expires.is_some_and(|deadline| deadline <= now) {
            self.remove(key);
            return None;
        }
        let previous = entry.touch;
        self.by_touch.remove(&previous);
        let touch = self.next_touch(key);
        let entry = self.entries.get_mut(key).expect("touched asset");
        entry.touch = touch;
        // A derivative inherits its source's remaining cache lifetime.
        let cache_for = entry.expires.map(|deadline| deadline.saturating_sub(now));
        Some(LoadedMedia { cache_for, ..entry.asset.clone() })
    }

    fn remove(&mut self, key: &JobKey) {
        if let Some(entry) = self.entries.remove(key) {
            self.by_touch.remove(&entry.touch);
            self.bytes -= entry.weight;
        }
    }

    fn evict_oldest(&mut self) -> Option<(JobKey, Entry)> {
        let (_, key) = self.by_touch.pop_first()?;
        let entry = self.entries.remove(&key).expect("indexed asset");
        self.bytes -= entry.weight;
        Some((key, entry))
    }

    fn put(&mut self, key: JobKey, loaded: LoadedMedia, now: Duration, limit: usize) {
        let bytes = match &loaded.asset {
            MediaAsset::Pixels(image) => image.frame().rgba.len(),
            MediaAsset::External(_) => return,
            MediaAsset::BrowserUri(uri) => uri.len(),
        };
        let encoded = match &key.source {
            ImageSource::Encoded { bytes, .. } => bytes.len(),
            _ => 0,
        };
        let weight = 256_usize.saturating_add(bytes).saturating_add(encoded);
        self.remove(&key);
        let Some(available) = limit.checked_sub(weight) else { return };
        for _ in 0..ADMISSION_EVICTIONS {
            if self.bytes <= available {
                break;
            }
            self.evict_oldest();
        }
        if self.bytes > available {
            return;
        }
        let touch = self.next_touch(&key);
        let expires = loaded.cache_for.map(|duration| now.saturating_add(duration));
        self.entries.insert(key, Entry { asset: loaded, weight, touch, expires });
        self.bytes += weight;
    }
}

#[derive(Default)]
struct Decoded {
    originals: Lru,
    variants: Lru,
    pressure: MemoryPressure,
}

impl Decoded {
    fn select(&mut self, key: &JobKey) -> (&mut Lru, usize) {
        if key.variant.is_some() {
            (&mut self.variants, VARIANTS.limit(self.pressure))
        } else {
            (&mut self.originals, ORIGINALS.limit(self.pressure))
        }
    }
}

#[derive(Default)]
pub(super) struct AssetCache(Mutex<Decoded>);

impl AssetCache {
    pub(super) fn set_pressure(&self, pressure: MemoryPressure) {
        self.0.lock().expect("asset cache").pressure = pressure;
    }

    pub(super) fn get(&self, key: &JobKey, now: Duration) -> Option<LoadedMedia> {
        self.0.lock().expect("asset cache").select(key).0.get(key, now)
    }

    pub(super) fn contains(&self, key: &JobKey) -> bool {
        self.0.lock().expect("asset cache").select(key).0.entries.contains_key(key)
    }

    pub(super) fn put(&self, key: JobKey, loaded: LoadedMedia, now: Duration) {
        let mut decoded = self.0.lock().expect("asset cache");
        let (cache, limit) = decoded.select(&key);
        cache.put(key, loaded, now, limit);
    }
}

impl ManagedCache for AssetCache {
    fn priority(&self) -> CachePriority {
        CachePriority::Assets
    }

    fn trim(&self, trim: &mut CacheTrim<'_>) {
        let pressure = trim.pressure();
        self.set_pressure(pressure);
        loop {
            let detached = {
                let mut decoded = self.0.lock().expect("asset cache");
                if decoded.variants.bytes > VARIANTS.limit(pressure) && trim.step() {
                    decoded.variants.evict_oldest()
                } else if decoded.originals.bytes > ORIGINALS.limit(pressure) && trim.step() {
                    decoded.originals.evict_oldest()
                } else {
                    None
                }
            };
            let Some(detached) = detached else { return };
            trim.defer_drop(detached);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::image::{AssetHandle, Image};

    #[test]
    fn warning_evicts_oldest_decoded_assets_within_the_reduced_budget() {
        let cache = AssetCache::default();
        let current = Duration::ZERO;
        let keys =
            ["first.png", "second.png", "third.png"].map(|path| JobKey { source: AssetHandle::new(path).unwrap().into(), variant: None });
        for key in &keys {
            let image = Image::rgba(1024, 1024, vec![0; 4 * MIB]);
            cache.put(key.clone(), LoadedMedia::pixels(image), current);
        }
        assert!(cache.get(&keys[0], current).is_some());
        cache.trim(&mut CacheTrim::new(MemoryPressure::Warning, false));
        assert!(cache.contains(&keys[0]));
        assert!(!cache.contains(&keys[1]));
        assert!(cache.contains(&keys[2]));
        assert!(cache.0.lock().unwrap().originals.bytes <= ORIGINALS.limit(MemoryPressure::Warning));
    }
}
