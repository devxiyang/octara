use super::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::hint::black_box;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Draw {
    key: DrawKey,
    original: usize,
}

thread_local! {
    static ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

struct CountingAllocator;

fn allocation() {
    let _ = ALLOCATIONS.try_with(|count| {
        if let Some(allocations) = count.get() {
            count.set(Some(allocations + 1));
        }
    });
}

// SAFETY: Allocation requests are counted per thread and forwarded to the
// system allocator without changing their pointers or layouts.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        allocation();
        // SAFETY: The caller supplied the layout for this request.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        allocation();
        // SAFETY: The caller supplied the layout for this request.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        allocation();
        // SAFETY: The caller provided the existing allocation and its layout.
        unsafe { System.realloc(pointer, layout, size) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: The caller provided the existing allocation and its layout.
        unsafe { System.dealloc(pointer, layout) };
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

#[test]
fn draw_key_compaction_matches_comparison_oracle() {
    let mut compactor = DrawCompactor::default();
    let mut seed = 0xc18e_f213_94c0_e681u64;
    let mut random = |range: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % u64::from(range)) as u32
    };
    for count in [0, 1, 2, 7, 31, 257, 549, 1024, 4096, 70_001].into_iter().chain(3..430) {
        let domain = (count as u32).max(1);
        let (states, ranks) = if domain > u32::from(u16::MAX) { (domain, domain) } else { (domain / 3 + 1, domain / 5 + 1) };
        let draws = (0..count).map(|original| Draw { key: DrawKey::new(random(ranks), random(states)), original }).collect::<Vec<_>>();
        let mut expected = draws.clone();
        expected.sort_by_key(|draw| draw.key);
        let mut ordered = Vec::with_capacity(count);
        compactor.emit(&draws, |draw| draw.key, |&draw| ordered.push(draw));
        assert_eq!(ordered, expected);
    }
}

#[test]
fn warm_draw_key_compaction_allocates_nothing() {
    const DRAWS: usize = 8192;
    let mut compactor = DrawCompactor::default();
    let draws = (0..DRAWS).map(|i| Draw { key: DrawKey::new((DRAWS - 1 - i) as u32, i as u32), original: i }).collect::<Vec<_>>();
    compactor.emit(&draws, |draw| draw.key, |_| {});

    let mut output = Vec::with_capacity(DRAWS);
    ALLOCATIONS.set(Some(0));
    for _ in 0..128 {
        output.clear();
        compactor.emit(black_box(&draws), |draw| draw.key, |draw| output.push(draw.original));
        black_box(&output);
    }
    let allocations = ALLOCATIONS.replace(None);
    assert_eq!(allocations, Some(0));
    assert!(output.into_iter().eq((0..DRAWS).rev()));
}

#[test]
fn warm_mixed_pass_reschedules_into_the_same_storage_without_allocating() {
    use crate::{
        plan::{Draw as NativeDraw, DrawScheduler, Instances, Paint, Pass, Shape},
        shape::ClipStack,
    };
    use octara_model::{geometry::Rect, theme::Color};

    let target = Rect::new(0.0, 0.0, 768.0, 512.0);
    let mut pass = Pass::default();
    for index in 0..60 {
        let quad = Paint {
            rect: [index as f32 * 8.0 + 7.0, 5.0, 42.0, 36.0],
            radius: [6.0; 4],
            shape: Shape::Quad { fill: Some(Color::WHITE), gradient: None, border_widths: [0.0; 4], border_color: Color::TRANSPARENT },
            ..Paint::default()
        };
        pass.push(Paint { shape: Shape::Shadow { color: Color::BLACK, sigma: 3.0 }, ..quad }, NativeDraw::Shadow);
        pass.push(quad, NativeDraw::Quad);
    }
    let clips = ClipStack::default();
    let mut scheduler = DrawScheduler::default();
    let mut instances = Instances::default();
    let mut batches = Vec::new();
    let mut segments = Vec::new();
    for spatial in [false, true] {
        pass.spatial = spatial;
        let schedule = |scheduler: &mut DrawScheduler, instances: &mut Instances, batches: &mut Vec<_>, segments: &mut Vec<_>| {
            scheduler.recycle_batches(batches);
            instances.clear();
            scheduler.schedule_bound_into(&pass, target, &clips, instances, batches, None, segments, |_, _, _| false);
        };
        for _ in 0..3 {
            schedule(&mut scheduler, &mut instances, &mut batches, &mut segments);
        }
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].cores.is_empty(), spatial);
        assert!(!segments[0].blended.is_empty());
        let expected = bytemuck::cast_slice::<_, u8>(&instances.draws).to_vec();

        ALLOCATIONS.set(Some(0));
        for _ in 0..128 {
            schedule(&mut scheduler, &mut instances, &mut batches, &mut segments);
            black_box(&instances.draws);
        }
        let allocations = ALLOCATIONS.replace(None);
        assert_eq!(allocations, Some(0));
        assert_eq!(bytemuck::cast_slice::<_, u8>(&instances.draws), expected);
    }
}
