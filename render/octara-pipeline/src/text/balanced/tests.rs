use super::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::hint::black_box;

thread_local! {
    static ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

struct CountingAllocator;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn count() {
    let _ = ALLOCATIONS.try_with(|allocations| {
        if let Some(previous) = allocations.get() {
            allocations.set(Some(previous + 1));
        }
    });
}

// SAFETY: Allocations are tracked separately and forwarded unchanged to System.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: The caller supplies a valid layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: The caller supplies a valid layout.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        // SAFETY: The pointer, layout and new size are unchanged.
        unsafe { System.realloc(ptr, layout, size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: The pointer and layout are unchanged.
        unsafe { System.dealloc(ptr, layout) }
    }
}

pub(crate) fn allocation_count<T>(run: impl FnOnce() -> T) -> (T, usize) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            ALLOCATIONS.set(None);
        }
    }
    ALLOCATIONS.set(Some(0));
    let reset = Reset;
    let value = run();
    let allocations = ALLOCATIONS.get().unwrap();
    drop(reset);
    (value, allocations)
}

fn positions(segments: &[(u32, u32)]) -> (Vec<u64>, Vec<u64>) {
    let mut starts = vec![0];
    let mut ends = vec![0];
    for &(body, space) in segments {
        ends.push(starts.last().unwrap() + u64::from(body));
        starts.push(ends.last().unwrap() + u64::from(space));
    }
    (starts, ends)
}

fn brute_force(segments: &[(u32, u32)], width: u32, quality: Quality) -> Vec<(usize, usize)> {
    let mut optimum = vec![((0, 0, false, 0), 0); segments.len() + 1];
    for end in 1..=segments.len() {
        let mut advance = 0;
        let last = quality == Quality::Pretty && end == segments.len();
        optimum[end] = (0..end)
            .rev()
            .map(|start| {
                let (body, space) = segments[start];
                advance += body + if start + 1 == end { 0 } else { space };
                let (excess, lines, _, raggedness) = optimum[start].0;
                let penalty = if last { 0 } else { u128::from(width.abs_diff(advance)).pow(2) };
                ((excess + advance.saturating_sub(width), lines + 1, last && start + 1 == end, raggedness + penalty), start)
            })
            .min()
            .unwrap();
    }
    let mut lines = Vec::new();
    let mut end = segments.len();
    while end > 0 {
        let start = optimum[end].1;
        lines.push((start, end));
        end = start;
    }
    lines.reverse();
    lines
}

#[test]
fn balanced_wrapping_matches_quadratic_oracle() {
    let mut scratch = Scratch::default();
    let mut seed = 0x21c4_a632_f81d_7e9bu64;
    let mut sample = || {
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        (seed.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32) as u32
    };
    for trial in 0..100_000 {
        let span = if trial % 71 == 0 { 180 } else { 30 };
        let count = sample() % span;
        let widths: Vec<_> = (0..count).map(|_| ((sample() % 48) + 1, sample() % 7)).collect();
        let (starts, ends) = positions(&widths);
        let width = sample() % (*starts.last().unwrap() as u32 + 17);
        for quality in [Quality::Balance, Quality::Pretty] {
            let path = scratch.solve(&starts, &ends, u64::from(width), quality);
            assert_eq!(path.ranges().collect::<Vec<_>>(), brute_force(&widths, width, quality), "{widths:?} {width} {quality:?}");
        }
    }
}

#[test]
fn warm_balanced_wrapping_uses_zero_heap_allocations() {
    let units: Vec<_> = (0..4000).map(|i| (i % 31 + 5, i % 3 + 1)).collect();
    let (starts, ends) = positions(&units);
    let mut scratch = Scratch::default();
    let _ = scratch.solve(&starts, &ends, 300, Quality::Balance);
    let (total, allocations) = allocation_count(|| {
        (100..150)
            .map(|width| {
                let quality = if width % 2 == 0 { Quality::Balance } else { Quality::Pretty };
                black_box(scratch.solve(black_box(&starts), black_box(&ends), black_box(width), quality).ranges().count())
            })
            .sum::<usize>()
    });
    assert!(total > 0);
    assert_eq!(allocations, 0);
}
