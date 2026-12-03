//! Keyed row measurements and prefix geometry for the virtual viewport.

use super::VirtualOptions;
use octara_core::model::{CacheLine, geometry::Vec2, memory::MemoryPressure};
use octara_core::runtime::{
    BuildCx, ReadCx, ScopedState, WriteCx,
    graph::{
        delta::{Changes, Cursor},
        list::{
            ListDelta, ReadList,
            seq::{RowSize, RowSummary, SumTree},
        },
    },
};
use rustc_hash::{FxHashMap, FxHashSet};
use std::hash::Hash;

/// What stays in place when a virtual viewport's extents change.
#[derive(Clone, Debug, PartialEq)]
pub enum AnchorState<K> {
    /// Keep the viewport at the end while follow-tail is active.
    End,
    /// Keep the keyed row at the sampled distance from the viewport's top.
    Row { key: K, offset: f64 },
}

/// The last scroll position for a cached virtual list.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtentPosition<K> {
    pub anchor: Option<AnchorState<K>>,
    /// Absolute logical offset, also used when the anchor key is absent.
    pub offset: Vec2,
}

type RowMeasurements<K> = FxHashMap<K, RowSize>;

struct CacheData<K> {
    // Most recently used first. Only the exact width keys and bucket positions move.
    by_width: CacheLine<[Option<(u32, u8)>; 4]>,
    measurements: [RowMeasurements<K>; 4],
    cursor: Cursor,
    position: Option<ExtentPosition<K>>,
}

impl<K: Eq + Hash> CacheData<K> {
    fn rank(&self, width: u32) -> Option<usize> {
        self.by_width.iter().position(|entry| entry.is_some_and(|(key, _)| key == width))
    }

    fn bucket(&mut self, width: u32, transient: bool) -> Option<&RowMeasurements<K>> {
        let rank = self.rank(width)?;
        let (_, slot) = self.by_width[rank]?;
        if !transient {
            self.by_width.0[..=rank].rotate_right(1);
        }
        Some(&self.measurements[usize::from(slot)])
    }

    fn bucket_mut(&mut self, width: u32) -> &mut RowMeasurements<K> {
        let rank = self.rank(width).unwrap_or_else(|| {
            let rank = self.by_width.iter().position(Option::is_none).unwrap_or(self.by_width.len() - 1);
            let slot = self.by_width[rank].map_or(rank as u8, |(_, slot)| slot);
            self.measurements[usize::from(slot)] = RowMeasurements::default();
            self.by_width.0[rank] = Some((width, slot));
            rank
        });
        self.by_width.0[..=rank].rotate_right(1);
        let (_, slot) = self.by_width[0].expect("settled width bucket");
        &mut self.measurements[usize::from(slot)]
    }

    fn trim(&mut self) {
        self.by_width = Default::default();
        self.measurements = Default::default();
    }

    fn invalidate(&mut self, changes: Changes<ListDelta<K>>) {
        let Changes::Delta(changes) = changes else {
            self.trim();
            return;
        };
        for delta in changes {
            if let ListDelta::Insert(key) | ListDelta::Remove(key) | ListDelta::Update(key) = delta {
                for rows in &mut self.measurements {
                    rows.remove(&key);
                }
            }
        }
    }
}

/// The measured dimensions and scroll position of one virtual list.
/// Allocate it in a scope that survives the list to reuse measurements across mounts.
pub struct ExtentCache<K>(ScopedState<CacheData<K>>);

impl<K> Copy for ExtentCache<K> {}

impl<K> Clone for ExtentCache<K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<K> PartialEq for ExtentCache<K> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl<K> Eq for ExtentCache<K> {}

impl<K: Clone + Eq + Hash + 'static> ExtentCache<K> {
    pub fn new(cx: &mut BuildCx<'_>) -> Self {
        let cache = Self(cx.alloc_scoped_state(CacheData {
            by_width: Default::default(),
            measurements: Default::default(),
            cursor: Cursor::default(),
            position: None,
        }));
        if let Some(pressure) = cx.memory_pressure() {
            cx.watch(
                move |read| read.get(pressure),
                move |write, pressure, _| {
                    if *pressure >= MemoryPressure::Warning {
                        cache.trim(write);
                    }
                },
            );
        }
        cache
    }

    pub fn position(self, read: &mut ReadCx<'_>) -> Option<ExtentPosition<K>> {
        read.scoped_state(self.0)?.position.clone()
    }

    pub fn save_position(self, read: &mut ReadCx<'_>, position: ExtentPosition<K>) {
        if let Some(data) = read.scoped_state_mut(self.0) {
            data.position = Some(position);
        }
    }

    /// Drops cached measurements while preserving the saved scroll position.
    pub fn trim(self, write: &mut WriteCx<'_>) {
        if let Some(data) = write.scoped_state_mut(self.0) {
            data.trim();
        }
    }

    fn remember(self, read: &mut ReadCx<'_>, width: u32, key: &K, size: RowSize) {
        if let Some(data) = read.scoped_state_mut(self.0) {
            let rows = data.bucket_mut(width);
            if let Some(previous) = rows.get_mut(key) {
                *previous = size;
            } else {
                rows.insert(key.clone(), size);
            }
        }
    }
}

/// Computes a row's height at the given logical viewport width without mounting it.
pub type MeasureHeight<K, T> = dyn Fn(&K, &T, f32) -> f32;

pub(super) struct ExtentIndex<K> {
    order: SumTree<K>,
    cursor: Cursor,
    estimated_row_height: f64,
    viewport_width: Option<u32>,
    transient: bool,
}

impl<K: Clone + Eq + Hash + 'static> ExtentIndex<K> {
    pub(super) fn new(estimated_row_height: f32) -> Self {
        Self {
            order: SumTree::default(),
            cursor: Cursor::default(),
            estimated_row_height: positive_height(estimated_row_height).unwrap_or(32.0),
            viewport_width: None,
            transient: false,
        }
    }

    pub(super) fn topology<T: 'static>(
        &mut self,
        read: &mut ReadCx<'_>,
        list: ReadList<K, T>,
        viewport_width: f32,
        transient: bool,
        options: &VirtualOptions<K, T>,
    ) {
        let width = viewport_width.to_bits();
        let same_width = self.viewport_width.replace(width) == Some(width);
        self.transient = transient;
        let changes = if options.measure_height.is_some() || options.extent_cache.is_some() {
            read.list_changes(list, &mut self.cursor)
        } else {
            read.list_topology_changes(list, &mut self.cursor)
        };

        let rebuild = |read: &mut ReadCx<'_>, order: &mut SumTree<K>, cached: Option<&RowMeasurements<K>>| {
            let (keys, changes) = match changes {
                Changes::Reset => (Some(read.keys(list)), Vec::new()),
                Changes::Delta(changes) => (None, changes),
            };
            if same_width && keys.is_none() && changes.is_empty() {
                return;
            }

            let mut topology = FxHashSet::default();
            let mut updated = FxHashSet::default();
            for delta in changes {
                match delta {
                    ListDelta::Insert(key) | ListDelta::Remove(key) => {
                        updated.insert(key.clone());
                        topology.insert(key);
                    }
                    ListDelta::Move { key, .. } => {
                        topology.insert(key);
                    }
                    ListDelta::Update(key) => {
                        updated.insert(key);
                    }
                    ListDelta::Reset => unreachable!("reset invalidates the cursor"),
                }
            }
            let mut upserts = Vec::new();
            for key in topology {
                let previous = order.size_of(&key);
                order.remove(&key);
                let content_changed = updated.remove(&key);
                if let Some(rank) = read.untrack(|read| read.rank(list, &key)) {
                    upserts.push((rank, key, previous.filter(|_| !content_changed)));
                }
            }

            let lookup = read.untracked_row_lookup(list);
            let size = |key: &K| {
                cached.and_then(|rows| rows.get(key).copied()).unwrap_or_else(|| {
                    let height =
                        options.measure_height.as_ref().and_then(|measure| positive_height(measure(key, lookup(key)?, viewport_width)));
                    RowSize { height: height.unwrap_or(self.estimated_row_height), width: 0.0 }
                })
            };
            if let Some(keys) = keys {
                let mut next = SumTree::default();
                for (rank, key) in keys.into_iter().enumerate() {
                    let previous = (same_width && options.measure_height.is_none()).then(|| order.size_of(&key)).flatten();
                    let extent = previous.unwrap_or_else(|| size(&key));
                    next.insert(rank, key, extent);
                }
                *order = next;
                return;
            }

            upserts.sort_unstable_by_key(|&(rank, ..)| rank);
            for (rank, key, previous) in upserts {
                let extent = if same_width { previous.unwrap_or_else(|| size(&key)) } else { RowSize::default() };
                order.insert(rank, key, extent);
            }
            if !same_width {
                order.rebuild_extents_linear(size);
            } else if options.measure_height.is_some() {
                for key in updated {
                    if order.rank(&key).is_some() {
                        order.set_size(&key, size(&key));
                    }
                }
            }
        };

        // Pull one exact-width bucket for the entire refresh.
        let mut rebuild = Some(rebuild);
        if let Some(cache) = options.extent_cache {
            read.with_scoped_state(cache.0, |read, data| {
                let changes = read.untrack(|read| read.list_changes(list, &mut data.cursor));
                data.invalidate(changes);
                let rows = data.bucket(width, transient);
                rebuild.take().expect("one rebuild")(read, &mut self.order, rows);
            });
        }
        if let Some(rebuild) = rebuild {
            rebuild(read, &mut self.order, None);
        }
    }

    pub(super) fn record_measurement(&mut self, read: &mut ReadCx<'_>, key: &K, mut size: RowSize, cache: Option<ExtentCache<K>>) {
        if !size.height.is_finite() {
            return;
        }
        size.height = size.height.max(1.0);
        size.width = if size.width.is_finite() { size.width.max(0.0) } else { 0.0 };
        self.order.set_size(key, size);
        if !self.transient
            && let (Some(cache), Some(width)) = (cache, self.viewport_width)
        {
            cache.remember(read, width, key, size);
        }
    }

    pub(super) fn summary(&self) -> RowSummary {
        self.order.summary()
    }

    pub(super) fn rank(&self, key: &K) -> Option<usize> {
        self.order.rank(key)
    }

    pub(super) fn rank_at(&self, offset: f64) -> usize {
        self.order.rank_at(offset)
    }

    pub(super) fn key_at(&self, rank: usize) -> Option<&K> {
        self.order.key_at(rank)
    }

    pub(super) fn offset(&self, rank: usize) -> f64 {
        self.order.offset(rank)
    }

    pub(super) fn size_of(&self, key: &K) -> Option<RowSize> {
        self.order.size_of(key)
    }
}

fn positive_height(height: f32) -> Option<f64> {
    (height.is_finite() && height > 0.0).then_some(f64::from(height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use octara_core::runtime::ReactiveWorld;

    fn measured(height: f64) -> RowSize {
        RowSize { height, width: 150.0 }
    }

    #[test]
    fn route_restores_measurements_and_position_at_the_exact_width() {
        let mut world = ReactiveWorld::new();
        let mut build = world.build(world.root_scope(), None);
        let cache = ExtentCache::new(&mut build);
        assert!(cache != ExtentCache::new(&mut build));
        let list = build.list_from([("a", 40.0), ("b", 35.0)]).read_only();
        let options = VirtualOptions::default().extent_cache(cache).measure_height(|_, item, width| item + (width - 300.0));
        let mut read = world.read();
        let mut initial = ExtentIndex::new(32.0);
        initial.topology(&mut read, list, 300.0, false, &options);
        assert_eq!(initial.offset(1), 40.0);
        initial.record_measurement(&mut read, &"a", measured(46.25), Some(cache));
        let position = ExtentPosition { anchor: Some(AnchorState::Row { key: "b", offset: 3.5 }), offset: Vec2::new(0.0, 49.75) };
        cache.save_position(&mut read, position.clone());

        let mut restored = ExtentIndex::new(32.0);
        restored.topology(&mut read, list, 300.25, false, &options);
        assert_eq!(restored.offset(1), 40.25);
        restored.topology(&mut read, list, 300.0, false, &options);
        assert_eq!(restored.size_of(&"a"), Some(measured(46.25)));
        assert_eq!(cache.position(&mut read), Some(position));
    }

    #[test]
    fn lru_promotes_exact_hits_and_skips_transient_widths() {
        let mut world = ReactiveWorld::new();
        let scope = world.root_scope();
        let mut build = world.build(scope, None);
        let cache = ExtentCache::new(&mut build);
        let list = build.list_from([(0, ())]).read_only();
        let options = VirtualOptions::default().extent_cache(cache).measure_height(|_, _, width| width);
        let mut index = ExtentIndex::new(32.0);
        let mut read = world.read();
        for width in [200.0, 200.25, 201.0, 202.0] {
            index.topology(&mut read, list, width, false, &options);
            index.record_measurement(&mut read, &0, measured(f64::from(width) + 20.0), Some(cache));
        }
        index.topology(&mut read, list, 200.0, false, &options);
        assert_eq!(index.offset(1), 220.0);
        for width in [200.25, 203.0, 204.0] {
            index.topology(&mut read, list, width, true, &options);
            index.record_measurement(&mut read, &0, measured(100.0), Some(cache));
        }
        assert_eq!(index.offset(1), 100.0);
        assert_eq!(
            read.scoped_state(cache.0).unwrap().by_width.each_ref().map(|slot| f32::from_bits(slot.as_ref().unwrap().0)),
            [200.0, 202.0, 201.0, 200.25],
        );
        // Settling at the last transient width preserves its current geometry.
        index.topology(&mut read, list, 204.0, false, &options);
        assert_eq!(index.offset(1), 100.0);
        index.record_measurement(&mut read, &0, measured(100.0), Some(cache));
        index.topology(&mut read, list, 200.25, true, &options);
        assert_eq!(index.offset(1), 200.25);
        index.topology(&mut read, list, 204.0, false, &options);
        assert_eq!(index.offset(1), 100.0);

        let position = ExtentPosition { anchor: Some(AnchorState::End), offset: Vec2::new(0.0, 50.0) };
        cache.save_position(&mut read, position.clone());
        cache.trim(&mut world.write(scope, None));
        let mut read = world.read();
        assert!(read.scoped_state(cache.0).unwrap().by_width.iter().all(Option::is_none));
        assert_eq!(cache.position(&mut read), Some(position));
        assert_eq!(index.offset(1), 100.0);
    }

    #[test]
    fn mixed_deltas_preserve_moved_measurements_and_invalidate_changed_rows() {
        let mut world = ReactiveWorld::new();
        let scope = world.root_scope();
        let mut build = world.build(scope, None);
        let cache = ExtentCache::new(&mut build);
        let list = build.list_from([(0, 20.0), (1, 30.0), (2, f32::NAN), (3, 50.0)]);
        let options = VirtualOptions::default().extent_cache(cache).measure_height(|_, item, _| *item);
        let mut index = ExtentIndex::new(32.0);
        for width in [301.0, 300.0] {
            index.topology(&mut world.read(), list.read_only(), width, false, &options);
            index.record_measurement(&mut world.read(), &0, measured(77.0), Some(cache));
            index.record_measurement(&mut world.read(), &3, measured(200.0), Some(cache));
        }
        let mut write = world.write(scope, None);
        write.move_row(list, &0, 2);
        write.remove_row(list, &1);
        write.insert_row(list, 1, 4, 12.0);
        write.update_row(list, &3, |height| *height = 80.0);
        index.topology(&mut world.read(), list.read_only(), 300.0, false, &options);
        assert_eq!((0..4).map(|rank| *index.key_at(rank).unwrap()).collect::<Vec<_>>(), [2, 4, 0, 3]);
        assert_eq!(index.rank(&0), Some(2));
        assert_eq!(index.offset(2), 44.0);
        assert_eq!(index.offset(3), 121.0);
        assert_eq!(index.offset(4), 201.0);
        assert_eq!(index.summary().max_width, 150.0);
        index.topology(&mut world.read(), list.read_only(), 301.0, false, &options);
        assert_eq!(index.offset(4), 201.0);

        // An update made while the list is unmounted also invalidates cached extents.
        world.write(scope, None).update_row(list, &0, |height| *height = 58.0);
        let mut restored = ExtentIndex::new(32.0);
        restored.topology(&mut world.read(), list.read_only(), 300.0, false, &options);
        assert_eq!(restored.offset(4), 182.0);
        assert_eq!(restored.summary().max_width, 0.0);
    }

    #[test]
    #[ignore = "microbenchmark, run in release mode with --ignored --nocapture"]
    fn rebuild_ten_thousand_exact_width_rows() {
        use std::hint::black_box;
        use std::time::{Duration, Instant};

        const ROWS: usize = 10_000;
        const SAMPLES: usize = 240;
        fn arithmetic_height(words: &[f32; 24], width: f32) -> f32 {
            let mut lines = 1;
            let mut advance = 0.0;
            for &word in words {
                if advance > 0.0 && advance + word > width {
                    lines += 1;
                    advance = 0.0;
                }
                advance += word;
            }
            lines as f32 * 18.0 + 8.0
        }

        let mut world = ReactiveWorld::new();
        let list = world
            .build(world.root_scope(), None)
            .list_from((0..ROWS).map(|key| (key, std::array::from_fn(|word| 8.0 + ((key * 17 + word * 23) % 64) as f32))));
        let options = VirtualOptions::default().measure_height(|_, words, width| arithmetic_height(words, width));
        let mut index = ExtentIndex::new(32.0);
        let mut read = world.read();
        index.topology(&mut read, list.read_only(), 360.0, true, &options);
        let mut times = [Duration::ZERO; SAMPLES];
        for (sample, elapsed) in times.iter_mut().enumerate() {
            let width = black_box(if sample % 2 == 0 { 320.0 } else { 480.0 });
            let start = Instant::now();
            index.topology(&mut read, list.read_only(), width, true, &options);
            black_box(index.summary());
            *elapsed = start.elapsed();
        }
        times.sort_unstable();
        let p50 = times[SAMPLES / 2];
        let p95 = times[SAMPLES * 95 / 100];
        eprintln!("10,000 rows with a 24-word arithmetic oracle: p50 {p50:?}, p95 {p95:?}, {SAMPLES} rebuilds");
        let width = 480.0;
        let expected =
            (0..ROWS).map(|key| read.with_row(list, &key, |words| f64::from(arithmetic_height(words.unwrap(), width)))).sum::<f64>();
        assert_eq!(index.summary(), RowSummary { count: ROWS, total_height: expected, max_width: 0.0 });
        assert_eq!(index.offset(ROWS), expected);
        assert!(p95 <= Duration::from_millis(2), "run with --release and verify the 2 ms target: {p95:?}");
    }
}
