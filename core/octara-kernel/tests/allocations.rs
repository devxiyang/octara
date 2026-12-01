use octara_kernel::{
    B32PrefixTree, BandAtlas, BitPattern, BitSearchIndex, BlockFlatTree, EntitySlot, FrameBump, Lca, ShadowRing128, TopoSignalSlab,
    lazy_drop,
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashSet};
use std::hint::black_box;
use std::num::NonZeroU64;
use std::sync::mpsc;

thread_local! {
    static ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

struct CountingAllocator;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn record_allocation() {
    let _ = ALLOCATIONS.try_with(|count| count.set(count.get().map(|n| n + 1)));
}

// SAFETY: The wrapper propagates the contracts to the system allocator and
// observes requests using only an allocation-free, thread-local counter.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        // SAFETY: This forwards the unchanged caller-provided allocation layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        // SAFETY: This forwards the unchanged caller-provided allocation layout.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record_allocation();
        // SAFETY: This forwards the unchanged pointer, layout, and size to the allocator that owns it.
        unsafe { System.realloc(ptr, layout, size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: This forwards the unchanged pointer and layout to the allocator that owns it.
        unsafe { System.dealloc(ptr, layout) };
    }
}

fn count_allocations(work: impl FnOnce()) -> usize {
    ALLOCATIONS.set(Some(0));
    work();
    ALLOCATIONS.replace(None).unwrap()
}

#[test]
fn warm_frames_use_no_heap_allocations() {
    const FRAMES: usize = 256;
    const VECTORS: usize = 12;
    let mut arena = FrameBump::new();
    let bump = count_allocations(|| {
        for frame in 0..FRAMES {
            for _ in 0..VECTORS {
                let mut values = arena.try_vec(32).unwrap();
                values.try_push(black_box(frame)).unwrap();
                black_box(&*values);
            }
            arena.reset();
        }
    });
    let heap = count_allocations(|| {
        for frame in 0..FRAMES {
            for _ in 0..VECTORS {
                let mut values = Vec::with_capacity(32);
                values.push(black_box(frame));
                black_box(values.as_slice());
            }
        }
    });
    assert_eq!(bump, 0);
    assert_eq!(heap, FRAMES * VECTORS);
    eprintln!("{FRAMES} warm frames: {bump} FrameBump allocations, {heap} fresh Vec allocations");
}

#[test]
fn warm_queues_use_no_heap_allocations() {
    const CAPACITY: usize = 256;
    const BATCHES: usize = 400;
    let (mut producer, mut consumer) = ShadowRing128::<_, CAPACITY>::new().split();
    let (mut drop_queue, mut worker) = lazy_drop::<_, CAPACITY>();
    let ring = count_allocations(|| {
        for batch in 0..BATCHES {
            for index in 0..CAPACITY {
                producer.try_push(black_box(batch ^ index)).unwrap();
                drop_queue.try_defer(black_box(batch ^ index)).unwrap();
            }
            assert_eq!(worker.drain(CAPACITY), CAPACITY);
            for index in 0..CAPACITY {
                assert_eq!(consumer.try_pop(), Some(batch ^ index));
            }
        }
    });
    let (sender, receiver) = mpsc::channel();
    let unbounded = count_allocations(|| {
        for batch in 0..BATCHES {
            for index in 0..CAPACITY {
                sender.send(black_box(batch ^ index)).unwrap();
            }
            for index in 0..CAPACITY {
                assert_eq!(receiver.try_recv().unwrap(), batch ^ index);
            }
        }
    });
    assert_eq!(ring, 0);
    assert!(unbounded > 0);
    eprintln!("{BATCHES} message batches: {ring} ring and deferred-drop allocations, {unbounded} unbounded channel allocations");
}

#[test]
fn warm_extent_reads_and_updates_use_no_heap_allocations() {
    const ROWS: usize = 100_000;
    let mut tree = B32PrefixTree::default();
    for rank in 0..ROWS {
        tree.insert(rank, 20.0);
    }
    let allocations = count_allocations(|| {
        for sample in 0..1000 {
            let rank = sample * 79_919 % ROWS;
            tree.set(black_box(rank), 15.0);
            let offset = tree.prefix(rank);
            assert_eq!(tree.rank_at(black_box(offset)), rank);
        }
    });
    assert_eq!(allocations, 0);
}

#[test]
fn warm_glyph_band_pressure_uses_no_heap_allocations() {
    const EDGE: u32 = 128;
    const TILES: u64 = (EDGE as u64 / 16).pow(2);
    let mut atlas = BandAtlas::new(EDGE);
    for id in 1..=TILES {
        assert!(atlas.allocate([16; 2], NonZeroU64::new(id).unwrap(), 1).is_some());
    }
    let allocations = count_allocations(|| {
        for frame in 2..=1001 {
            let id = NonZeroU64::new(TILES + frame).unwrap();
            assert!(atlas.pin([0, 0], NonZeroU64::MIN, frame));
            assert!(atlas.allocate([16; 2], id, frame).is_none());
            assert_eq!(atlas.allocate_evicting([16; 2], id, frame).unwrap().victims().count(), 1);
            black_box(&atlas);
        }
    });
    assert_eq!(allocations, 0);
}

#[test]
fn dense_slot_keys_use_no_heap_allocations() {
    let allocations = count_allocations(|| {
        for index in 0..100_000 {
            let slot = EntitySlot::new(black_box(index), 100).unwrap();
            let next = slot.next_generation().unwrap();
            assert_eq!(EntitySlot::from_bits(next.bits()).index(), index);
            assert_eq!(next.generation(), 101);
        }
    });
    assert_eq!(allocations, 0);
}

#[test]
fn warm_topological_propagation_uses_no_heap_allocations() {
    let rows: [&[u32]; 4] = [&[1, 2], &[3], &[3], &[]];
    let depths = [0, 4, 64, 255];
    let mut slab = TopoSignalSlab::new(&depths);
    for (node, row) in rows.into_iter().enumerate() {
        slab.replace_subscribers(node as u32, row);
    }
    let allocations = count_allocations(|| {
        for _ in 0..1000 {
            slab.mark_dirty(0);
            let mut evaluated = 0;
            slab.drain(|node| {
                assert_eq!(node, evaluated);
                evaluated += 1;
                true
            });
            assert_eq!(evaluated, 4);
        }
    });
    let collection_allocations = count_allocations(|| {
        for _ in 0..1000 {
            let mut queue = BinaryHeap::from([Reverse((depths[0], 0u32))]);
            let mut pending = HashSet::from([0]);
            let mut evaluated = 0;
            while let Some(Reverse((_, node))) = queue.pop() {
                pending.remove(&node);
                assert_eq!(node, evaluated);
                evaluated += 1;
                for &next in rows[node as usize] {
                    if pending.insert(next) {
                        queue.push(Reverse((depths[next as usize], next)));
                    }
                }
            }
            assert_eq!(evaluated, 4);
        }
    });
    assert_eq!(allocations, 0);
    assert!(collection_allocations >= 1000);
}

#[test]
fn warm_block_edits_and_range_splits_use_no_heap_allocations() {
    let mut tree = BlockFlatTree::default();
    for value in 0..256 {
        assert!(tree.insert_leaf(tree.len(), &[], value));
    }
    let edit = |tree: &mut BlockFlatTree<i32>| {
        assert!(tree.insert_leaf(256, &[], 256));
        assert_eq!(tree.chunks().count(), 2);
        assert_eq!(tree.subtree_range(129), Some(129..130));
        let (before, after) = tree.values_mut().split_at(129);
        let (inserted, after) = after.split_at(1);
        inserted.into_chunks().next().unwrap()[0] = black_box(400);
        assert_eq!(before.into_chunks().map(|slice| slice.len()).sum::<usize>(), 129);
        assert_eq!(after.into_chunks().map(|slice| slice.len()).sum::<usize>(), 127);
        assert_eq!(tree.get(129), Some(&400));
        for _ in 0..66 {
            assert_eq!(tree.remove_subtree(128, &[]), Some(1));
        }
        assert_eq!(tree.chunks().count(), 1);
        for value in 191..256 {
            assert!(tree.insert_leaf(tree.len(), &[], value));
        }
    };
    edit(&mut tree);
    let allocations = count_allocations(|| {
        for _ in 0..128 {
            edit(&mut tree);
        }
    });
    assert_eq!(allocations, 0);
}

#[test]
fn warm_ancestor_queries_use_no_heap_allocations() {
    let parents: Vec<_> = (0..4096u32).map(|node| node.checked_sub(1).map(|node| node / 2)).collect();
    let index = Lca::from_parents(&parents).unwrap();
    let allocations = count_allocations(|| {
        for node in 1..4096 {
            let parent = (node - 1) / 2;
            assert_eq!(index.query(black_box(node), parent), Some(parent));
        }
    });
    assert_eq!(allocations, 0);
}

#[test]
fn warm_bit_search_uses_no_heap_allocations() {
    let index = BitSearchIndex::new(["Open command palette", "Preferences", "Close window"]);
    let allocations = count_allocations(|| {
        for _ in 0..1000 {
            let pattern = BitPattern::new(black_box("cmd")).unwrap();
            assert_eq!(pattern.edit_distance("cwd"), 1);
            assert_eq!(pattern.substring_distance("terminal cwd"), 1);
            let mut hits = 0;
            index.filter_subsequences(&pattern, |row, range| {
                assert_eq!(row, 0);
                assert_eq!(range, 5..12);
                hits += 1;
            });
            assert_eq!(hits, 1);

            let exact = BitPattern::new(black_box("command")).unwrap();
            assert!(exact.matches_prefix("command palette"));
            let mut hits = 0;
            index.filter_substrings(&exact, |row| {
                assert_eq!(row, 0);
                hits += 1;
            });
            assert_eq!(hits, 1);
        }
    });
    assert_eq!(allocations, 0);
}

#[test]
fn warm_timers_streams_and_membership_use_no_heap_allocations() {
    use octara_kernel::{BinaryFuse8, DeltaRead, DeltaRing, TimingWheel, prefetch_read};

    let mut wheel = TimingWheel::with_capacity(0, 128, 64);
    let mut ring = DeltaRing::new(128);
    let filter = BinaryFuse8::new(0..4_096).expect("static filter");
    let allocations = count_allocations(|| {
        for batch in 0..1_000 {
            let now = batch * 512;
            for offset in 0..64 {
                let future = wheel.insert(now + 120_000 + offset, 0, offset);
                assert_eq!(wheel.cancel(future), Some(offset));
                wheel.insert(now + offset, 7, offset);
            }
            while let Some((_, value)) = wheel.pop_due(now + 64) {
                prefetch_read(&value);
                assert!(filter.may_contain(value));
                ring.push(value);
            }
            let cursor = ring.current_seq() - 64;
            let DeltaRead::Items(items) = ring.read(cursor) else { panic!("retained batch") };
            assert_eq!(items.last().map(|(_, value)| *value), Some(63));
        }
    });
    assert_eq!(allocations, 0);
}
