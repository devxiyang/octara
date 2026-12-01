//! Scale-specific drawing geometry and atlas bindings retained by chunk identity.

use super::atlas::{AtlasHandle, AtlasIdentity};
use super::instances::PrimitivePayload;
use super::retained::SpanKey;
use super::{ClipNode, DrawSample, DrawSegment, GlyphRequest, Instances, Paint, PlannedBatch, union};
use crate::shape::ClipGeometry;
use octara_model::geometry::{Rect, Vec2};
use octara_model::memory::{CacheBudget, CacheTrim, MemoryPressure};
use octara_model::paint::{ChunkId, Part, PlacedItem};
use rustc_hash::FxHashMap;
use std::hash::Hash;
use std::sync::{
    Arc, Weak,
    atomic::{AtomicU64, Ordering},
};

const MAX_RECORDS: usize = 32_768;
const MAX_SCHEDULED_BYTES: usize = 32 * 1024 * 1024;
const MAX_SCHEDULED_CHUNKS: usize = 2048;
const EXPIRY_CHECKS: usize = 8;
const EVICTION_ROUNDS: usize = 16;
const SAMPLES_PER_ROUND: usize = 5;
const NO_HANDLE: u64 = u64::MAX;

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct ChunkKey {
    id: ChunkId,
    revision: u64,
    scale: u32,
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct OperationKey {
    address: usize,
    origin: [u32; 2],
    fade: u32,
    outline_glyph: bool,
}

#[derive(Default)]
pub struct ChunkPlanCache {
    chunks: SampledCache<ChunkKey, ChunkInstances>,
    frame: u64,
    records: usize,
    record_pressure: usize,
    atlas: Option<AtlasIdentity>,
    scheduled: SampledCache<SpanKey, ScheduledEntry>,
    scheduled_bytes: usize,
    scheduled_frame: u64,
    scheduled_evictions: usize,
    pressure: MemoryPressure,
}

/// Dense slots allow bounded sampling and expiry checks even when the hash table is sparse.
struct SampledCache<K, V> {
    slots: Vec<(K, V)>,
    index: FxHashMap<K, usize>,
    expiry_cursor: usize,
    random: u64,
}

impl<K, V> Default for SampledCache<K, V> {
    fn default() -> Self {
        Self { slots: Vec::new(), index: FxHashMap::default(), expiry_cursor: 0, random: 0xa46e_4f23_7141_9d57 }
    }
}

impl<K: Clone + Eq + Hash, V> SampledCache<K, V> {
    fn clear(&mut self) {
        self.slots.clear();
        self.index.clear();
        self.expiry_cursor = 0;
    }

    fn insert(&mut self, key: K, value: V) -> usize {
        let slot = self.slots.len();
        let previous = self.index.insert(key.clone(), slot);
        debug_assert!(previous.is_none());
        self.slots.push((key, value));
        slot
    }

    fn remove(&mut self, slot: usize) -> V {
        let (key, value) = self.slots.swap_remove(slot);
        self.index.remove(&key);
        if let Some((moved, _)) = self.slots.get(slot) {
            *self.index.get_mut(moved).expect("moved cache entry") = slot;
        }
        value
    }

    fn expire(&mut self, expired: impl Fn(&V) -> bool, mut removed: impl FnMut(V)) {
        for _ in 0..self.slots.len().min(EXPIRY_CHECKS) {
            self.expiry_cursor %= self.slots.len();
            if expired(&self.slots[self.expiry_cursor].1) {
                removed(self.remove(self.expiry_cursor));
            } else {
                self.expiry_cursor += 1;
            }
        }
    }

    fn oldest(&mut self, frame: u64, touched: impl Fn(&V) -> u64) -> Option<usize> {
        let len = self.slots.len();
        let age = |slot: usize| frame.wrapping_sub(touched(&self.slots[slot].1));
        if len <= SAMPLES_PER_ROUND {
            return (0..len).max_by_key(|&slot| age(slot));
        }
        // xorshift64* samples the dense slots without walking hash buckets.
        let mut random = self.random;
        let oldest = (0..SAMPLES_PER_ROUND)
            .map(|_| {
                random ^= random >> 12;
                random ^= random << 25;
                random ^= random >> 27;
                (random.wrapping_mul(0x2545_f491_4f6c_dd1d) % len as u64) as usize
            })
            .max_by_key(|&slot| age(slot));
        self.random = random;
        oldest
    }

    fn coldest(&self, frame: u64, touched: impl Fn(&V) -> u64) -> Vec<K> {
        let mut cold = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(index, (_, entry))| {
                let age = frame.wrapping_sub(touched(entry));
                (age > 0).then_some((age, index))
            })
            .collect::<Vec<_>>();
        cold.sort_unstable_by(|left, right| right.cmp(left));
        cold.into_iter().map(|(_, index)| self.slots[index].0.clone()).collect()
    }
}

struct ScheduledEntry {
    allocation: Weak<[Part]>,
    chunk: Arc<ScheduledChunk>,
    touched: u64,
    bytes: usize,
}

/// Software-scheduled geometry with indices local to one chunk.
pub struct ScheduledChunk {
    pub instances: Instances,
    pub clips: Vec<ClipNode>,
    pub batches: Vec<PlannedBatch>,
    pub segment: DrawSegment,
    pub handles: Vec<AtlasHandle>,
    pub rank_span: u32,
    pub(super) drawing_count: usize,
    pub bounds: Rect,
}

impl ScheduledChunk {
    pub fn new(
        instances: Instances,
        clips: Vec<ClipNode>,
        batches: Vec<PlannedBatch>,
        segment: DrawSegment,
        handles: Vec<AtlasHandle>,
        rank_span: u32,
    ) -> Self {
        let bounds = batches.iter().map(PlannedBatch::coverage).fold(Rect::default(), union);
        Self { instances, clips, batches, segment, handles, rank_span, bounds, drawing_count: 0 }
    }

    fn bytes(&self) -> usize {
        super::instances::payload_bytes(&self.instances, 0, &self.clips) as usize
            + self.batches.iter().map(PlannedBatch::size).sum::<usize>()
            + size_of_val(self.handles.as_slice())
    }
}

struct ChunkInstances {
    parts: Weak<[Part]>,
    operations: FxHashMap<OperationKey, Arc<[ChunkInstance]>>,
    primitives: FxHashMap<OperationKey, Arc<PackedPrimitive>>,
    clips: FxHashMap<(OperationKey, [u32; 4]), ClipGeometry>,
    used: u64,
    records: usize,
}

impl ChunkInstances {
    fn new(parts: &Arc<[Part]>, used: u64) -> Self {
        Self {
            parts: Arc::downgrade(parts),
            operations: FxHashMap::default(),
            primitives: FxHashMap::default(),
            clips: FxHashMap::default(),
            used,
            records: 0,
        }
    }
}

pub(crate) struct PackedPrimitive {
    pub(crate) paint: Paint,
    pub(crate) payload: PrimitivePayload,
}

impl PackedPrimitive {
    fn new(paint: Paint) -> Self {
        Self { paint, payload: PrimitivePayload::pack(paint) }
    }
}

pub(crate) struct ChunkInstance {
    pub(crate) paint: Paint,
    pub(crate) glyph: GlyphRequest,
    atlas: AtomicU64,
}

impl ChunkInstance {
    pub(crate) fn glyph(paint: Paint, glyph: GlyphRequest) -> Self {
        Self { paint, glyph, atlas: AtomicU64::new(NO_HANDLE) }
    }
}

impl ChunkPlanCache {
    /// Reclaim cold software plans while keeping the last frame's working set.
    pub fn trim_memory(&mut self, trim: &mut CacheTrim<'_>) {
        self.pressure = trim.pressure();
        if self.pressure == MemoryPressure::Normal {
            return;
        }
        let records = CacheBudget::reclaimable(MAX_RECORDS).limit(self.pressure);
        if self.records > records {
            for key in self.chunks.coldest(self.frame, |entry| entry.used) {
                if self.records <= records || !trim.step() {
                    break;
                }
                let entry = self.chunks.remove(self.chunks.index[&key]);
                self.records -= entry.records.max(1);
                trim.defer_drop(entry);
            }
        }
        let bytes = CacheBudget::reclaimable(MAX_SCHEDULED_BYTES).limit(self.pressure);
        let chunks = CacheBudget::reclaimable(MAX_SCHEDULED_CHUNKS).limit(self.pressure);
        if self.scheduled_bytes > bytes || self.scheduled.slots.len() > chunks {
            for key in self.scheduled.coldest(self.scheduled_frame, |entry| entry.touched) {
                if (self.scheduled_bytes <= bytes && self.scheduled.slots.len() <= chunks) || !trim.step() {
                    break;
                }
                let entry = self.scheduled.remove(self.scheduled.index[&key]);
                self.scheduled_bytes -= entry.bytes;
                trim.defer_drop(entry);
            }
        }
    }

    /// Restricts cached sample handles to the device atlas that produced them.
    pub fn bind_atlas(&mut self, atlas: AtlasIdentity) {
        if self.atlas != Some(atlas) {
            self.chunks.clear();
            self.scheduled.clear();
            self.records = 0;
            self.record_pressure = 0;
            self.scheduled_bytes = 0;
            self.atlas = Some(atlas);
        }
    }

    pub fn begin_schedule(&mut self) {
        self.scheduled_frame = self.scheduled_frame.wrapping_add(1);
        self.scheduled_evictions = EVICTION_ROUNDS;
        self.scheduled.expire(|entry| entry.allocation.strong_count() == 0, |entry| self.scheduled_bytes -= entry.bytes);
    }

    pub(super) fn scheduled(&mut self, key: &SpanKey, allocation: &Weak<[Part]>) -> Option<Arc<ScheduledChunk>> {
        let slot = *self.scheduled.index.get(key)?;
        let entry = &mut self.scheduled.slots[slot].1;
        if !entry.allocation.ptr_eq(allocation) {
            return None;
        }
        entry.touched = self.scheduled_frame;
        Some(entry.chunk.clone())
    }

    pub(super) fn retain_schedule(&mut self, key: SpanKey, allocation: Weak<[Part]>, chunk: Arc<ScheduledChunk>) {
        let bytes = chunk.bytes().max(1);
        let byte_limit = CacheBudget::reclaimable(MAX_SCHEDULED_BYTES).limit(self.pressure);
        let entry_limit = CacheBudget::reclaimable(MAX_SCHEDULED_CHUNKS).limit(self.pressure);
        if bytes > byte_limit {
            return;
        }
        if let Some(&slot) = self.scheduled.index.get(&key) {
            self.scheduled_bytes -= self.scheduled.remove(slot).bytes;
        }
        while self.scheduled.slots.len() >= entry_limit || self.scheduled_bytes + bytes > byte_limit {
            if self.scheduled_evictions == 0 {
                return;
            }
            self.scheduled_evictions -= 1;
            let slot = self.scheduled.oldest(self.scheduled_frame, |entry| entry.touched).expect("cache over capacity");
            // Keep chunks already used by this frame in preference to new admissions.
            if self.scheduled.slots[slot].1.touched != self.scheduled_frame {
                self.scheduled_bytes -= self.scheduled.remove(slot).bytes;
            }
        }
        self.scheduled.insert(key, ScheduledEntry { allocation, chunk, touched: self.scheduled_frame, bytes });
        self.scheduled_bytes += bytes;
    }

    pub(crate) fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        self.chunks.expire(|entry| entry.parts.strong_count() == 0, |entry| self.records -= entry.records.max(1));
        let pressure = std::mem::take(&mut self.record_pressure);
        if pressure != 0 {
            let limit = CacheBudget::reclaimable(MAX_RECORDS).limit(self.pressure);
            let target = (limit * 7 / 8).min(limit.saturating_sub(pressure));
            for _ in 0..EVICTION_ROUNDS {
                if self.records <= target {
                    break;
                }
                let slot = self.chunks.oldest(self.frame, |entry| entry.used).expect("cache over capacity");
                self.records -= self.chunks.remove(slot).records.max(1);
            }
        }
    }

    pub(crate) fn get(
        &mut self,
        item: PlacedItem<'_>,
        origin: Vec2,
        scale: f32,
        outline_glyph: bool,
        pack: impl FnOnce() -> Vec<ChunkInstance>,
    ) -> Arc<[ChunkInstance]> {
        let Some((slot, mut key)) = self.operation(item, origin, scale) else { return pack().into() };
        key.outline_glyph = outline_glyph;
        if let Some(instances) = self.chunks.slots[slot].1.operations.get(&key) {
            return instances.clone();
        }
        let instances: Arc<[_]> = pack().into();
        let count = instances.len().max(1);
        if let Some(entry) = self.reserve_records(slot, count) {
            entry.operations.insert(key, instances.clone());
        }
        instances
    }

    pub(crate) fn primitive(
        &mut self,
        item: PlacedItem<'_>,
        origin: Vec2,
        scale: f32,
        pack: impl FnOnce() -> Paint,
    ) -> Arc<PackedPrimitive> {
        let Some((slot, key)) = self.operation(item, origin, scale) else { return Arc::new(PackedPrimitive::new(pack())) };
        if let Some(primitive) = self.chunks.slots[slot].1.primitives.get(&key) {
            return primitive.clone();
        }
        let primitive = Arc::new(PackedPrimitive::new(pack()));
        if let Some(entry) = self.reserve_records(slot, 1) {
            entry.primitives.insert(key, primitive.clone());
        }
        primitive
    }

    pub(crate) fn clip(&mut self, item: PlacedItem<'_>, rect: Rect, radius: [f32; 4], scale: f32) -> ClipGeometry {
        let pack = || ClipGeometry::new(rect, radius, scale);
        let Some((slot, operation)) = self.operation(item, Vec2::default(), scale) else { return pack() };
        let key = (operation, [rect.x, rect.y, rect.w, rect.h].map(f32::to_bits));
        if let Some(&clip) = self.chunks.slots[slot].1.clips.get(&key) {
            return clip;
        }
        let clip = pack();
        if let Some(entry) = self.reserve_records(slot, 1) {
            entry.clips.insert(key, clip);
        }
        clip
    }

    fn reserve_records(&mut self, slot: usize, count: usize) -> Option<&mut ChunkInstances> {
        let entry = &mut self.chunks.slots[slot].1;
        // An empty chunk already consumes one record of the budget.
        let added = count - usize::from(entry.records == 0);
        let limit = CacheBudget::reclaimable(MAX_RECORDS).limit(self.pressure);
        if added > limit.saturating_sub(self.records) {
            if count <= MAX_RECORDS {
                self.record_pressure = self.record_pressure.max(added);
            }
            return None;
        }
        entry.records += count;
        self.records += added;
        Some(entry)
    }

    fn operation(&mut self, item: PlacedItem<'_>, origin: Vec2, scale: f32) -> Option<(usize, OperationKey)> {
        let chunk = item.chunk?;
        let key = ChunkKey { id: chunk.id, revision: chunk.content_rev, scale: scale.to_bits() };
        let slot = if let Some(&slot) = self.chunks.index.get(&key) {
            slot
        } else {
            if self.records >= CacheBudget::reclaimable(MAX_RECORDS).limit(self.pressure) {
                self.record_pressure = self.record_pressure.max(1);
                return None;
            }
            self.records += 1;
            self.chunks.insert(key, ChunkInstances::new(&chunk.parts, self.frame))
        };
        let entry = &mut self.chunks.slots[slot].1;
        if !std::ptr::eq(entry.parts.as_ptr(), Arc::as_ptr(&chunk.parts)) {
            self.records -= entry.records.saturating_sub(1);
            *entry = ChunkInstances::new(&chunk.parts, self.frame);
        }
        entry.used = self.frame;
        let key = OperationKey {
            address: std::ptr::from_ref(item.item).addr(),
            origin: [origin.x.to_bits(), origin.y.to_bits()],
            fade: item.fade.to_bits(),
            outline_glyph: false,
        };
        Some((slot, key))
    }
}

#[derive(Default)]
pub struct SampleHints {
    atlas: Option<AtlasIdentity>,
    runs: Vec<HintRun>,
}

struct HintRun {
    start: usize,
    first: usize,
    count: usize,
    instances: Arc<[ChunkInstance]>,
}

impl SampleHints {
    pub(crate) fn reset(&mut self, cache: Option<&ChunkPlanCache>) {
        self.atlas = cache.and_then(|cache| cache.atlas);
        self.runs.clear();
    }

    pub(crate) fn add(&mut self, start: usize, index: usize, instances: &Arc<[ChunkInstance]>) {
        if let Some(last) = self.runs.last_mut()
            && last.start + last.count == start
            && last.first + last.count == index
            && Arc::ptr_eq(&last.instances, instances)
        {
            last.count += 1;
        } else {
            self.runs.push(HintRun { start, first: index, count: 1, instances: instances.clone() });
        }
    }

    pub(crate) fn load(&self, atlas: AtlasIdentity, samples: &[DrawSample]) -> Vec<Option<AtlasHandle>> {
        let mut hints = Vec::new();
        self.load_into(atlas, samples, &mut hints);
        hints
    }

    pub(crate) fn load_into(&self, atlas: AtlasIdentity, samples: &[DrawSample], hints: &mut Vec<Option<AtlasHandle>>) {
        hints.clear();
        if self.atlas != Some(atlas) || self.runs.is_empty() {
            return;
        }
        hints.resize(samples.len(), None);
        for run in &self.runs {
            for (index, instance) in run.instances[run.first..run.first + run.count].iter().enumerate() {
                let value = instance.atlas.load(Ordering::Relaxed);
                if value != NO_HANDLE {
                    hints[run.start + index] = Some(AtlasHandle { slot: value as u32, epoch: (value >> 32) as u32 });
                }
            }
        }
    }

    pub(crate) fn store(&self, atlas: AtlasIdentity, handles: &[Option<AtlasHandle>]) {
        if self.atlas != Some(atlas) {
            return;
        }
        for run in &self.runs {
            for (index, instance) in run.instances[run.first..run.first + run.count].iter().enumerate() {
                let value = handles[run.start + index].map_or(NO_HANDLE, |handle| (u64::from(handle.epoch) << 32) | u64::from(handle.slot));
                instance.atlas.store(value, Ordering::Relaxed);
            }
        }
    }
}

/// Frame-dependent placement and clipping for one chunk's packed geometry.
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C, align(32))]
pub struct ChunkHeader {
    pub rank_base: u32,
    pub spatial_slot: u32,
    pub ancestor_clip: u32,
    /// Nonzero depth-rank denominator for this pass, or zero for painter-ordered chunks.
    pub flags: u32,
    pub clip_rect: [f32; 4],
}

const _: () = assert!(size_of::<ChunkHeader>() == 32 && align_of::<ChunkHeader>() == 32);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn record_eviction_stops_at_the_frame_budget_and_prefers_cold_chunks() {
        let parts = Arc::from([]);
        let count = 128;
        let frame = 128;
        let mut cache = ChunkPlanCache { records: MAX_RECORDS, frame, record_pressure: MAX_RECORDS / 2, ..ChunkPlanCache::default() };
        let hot = (0..count)
            .filter_map(|index| {
                let key = ChunkKey { id: ChunkId::new(), revision: 0, scale: 1.0f32.to_bits() };
                let hot = index % 8 == 0;
                let used = if hot { frame } else { 0 };
                let chunk = ChunkInstances { records: MAX_RECORDS / count, ..ChunkInstances::new(&parts, used) };
                cache.chunks.insert(key, chunk);
                hot.then_some(key)
            })
            .collect::<Vec<_>>();

        cache.begin_frame();
        assert_eq!(cache.chunks.slots.len(), count - EVICTION_ROUNDS);
        assert_eq!(cache.records, MAX_RECORDS - EVICTION_ROUNDS * (MAX_RECORDS / count));
        assert!(hot.iter().all(|key| cache.chunks.index.contains_key(key)));

        drop(parts);
        cache.begin_frame();
        assert_eq!(cache.chunks.slots.len(), count - EVICTION_ROUNDS - EXPIRY_CHECKS);
        for (slot, (key, _)) in cache.chunks.slots.iter().enumerate() {
            assert_eq!(cache.chunks.index.get(key), Some(&slot));
        }
    }

    #[test]
    fn critical_pressure_keeps_the_current_chunk_plan() {
        let parts = Arc::from([]);
        let mut cache = ChunkPlanCache { records: 2, frame: 1, ..ChunkPlanCache::default() };
        let [cold, live] = std::array::from_fn(|_| ChunkKey { id: ChunkId::new(), revision: 0, scale: 1.0f32.to_bits() });
        cache.chunks.insert(cold, ChunkInstances::new(&parts, 0));
        cache.chunks.insert(live, ChunkInstances::new(&parts, 1));
        cache.trim_memory(&mut CacheTrim::new(MemoryPressure::Critical, false));
        assert_eq!(cache.records, 1);
        assert!(!cache.chunks.index.contains_key(&cold));
        assert!(cache.chunks.index.contains_key(&live));
        cache.trim_memory(&mut CacheTrim::new(MemoryPressure::Normal, false));
        assert_eq!(cache.pressure, MemoryPressure::Normal);
    }

    #[test]
    fn scheduled_admissions_share_a_frame_budget() {
        let parts: Arc<[Part]> = Arc::from([]);
        let keys = (0..MAX_SCHEDULED_CHUNKS + EVICTION_ROUNDS + 1).map(|_| SpanKey::test_key(ChunkId::new())).collect::<Vec<_>>();
        let allocation = Arc::downgrade(&parts);
        let chunk = Arc::new(ScheduledChunk::new(
            Instances::default(),
            Vec::new(),
            Vec::new(),
            DrawSegment { cores: 0..0, blended: 0..0 },
            Vec::new(),
            0,
        ));
        let mut cache = ChunkPlanCache::default();
        cache.begin_schedule();
        for key in &keys[..MAX_SCHEDULED_CHUNKS] {
            cache.retain_schedule(key.clone(), allocation.clone(), chunk.clone());
        }
        cache.begin_schedule();
        let hot = &keys[0];
        assert!(cache.scheduled(hot, &allocation).is_some());

        for key in &keys[MAX_SCHEDULED_CHUNKS..] {
            cache.retain_schedule(key.clone(), allocation.clone(), chunk.clone());
        }
        for key in &keys[MAX_SCHEDULED_CHUNKS..MAX_SCHEDULED_CHUNKS + EVICTION_ROUNDS] {
            assert!(cache.scheduled(key, &allocation).is_some());
        }
        let skipped = keys.last().unwrap();
        assert!(cache.scheduled(skipped, &allocation).is_none());
        assert!(cache.scheduled(hot, &allocation).is_some());
        assert_eq!(cache.scheduled.slots.len(), MAX_SCHEDULED_CHUNKS);
        assert_eq!(cache.scheduled_bytes, MAX_SCHEDULED_CHUNKS);
    }
}
