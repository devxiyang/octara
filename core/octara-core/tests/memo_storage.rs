use octara_core::runtime::ReactiveWorld;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

struct BufferAllocator;

static BUFFER: AtomicUsize = AtomicUsize::new(0);
static STORAGE_CHANGES: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

fn record_allocation() {
    let _ = ALLOCATIONS.try_with(|count| count.set(count.get().map(|n| n + 1)));
}

// Every operation forwards the original allocation and layout to the system
// allocator. The warm propagation probe counts requests on its test thread.
unsafe impl GlobalAlloc for BufferAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ptr.addr() == BUFFER.load(Relaxed) {
            STORAGE_CHANGES.fetch_add(1, Relaxed);
        }
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record_allocation();
        if ptr.addr() == BUFFER.load(Relaxed) {
            STORAGE_CHANGES.fetch_add(1, Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[test]
fn warm_propagation_reuses_wide_fanout_and_nested_dependency_storage() {
    const INPUTS: usize = 32;
    const OUTPUTS: usize = 96;
    let mut world = ReactiveWorld::new();
    let scope = world.root_scope();
    let mut build = world.build(scope, None);
    let inputs = std::array::from_fn::<_, INPUTS, _>(|_| build.signal(0));
    let choose_deep = build.signal(false);
    let sum = build.memo(move |read| inputs.iter().rev().map(|&input| read.get(input)).sum::<usize>());
    let outputs = std::array::from_fn::<_, OUTPUTS, _>(|index| build.memo(move |read| read.get(sum) + index));
    let mut tail = sum;
    for _ in 0..4 {
        let input = tail;
        tail = build.memo(move |read| read.get(input) + 1);
    }
    let joined = build.memo(move |read| {
        let total = outputs.iter().map(|&output| read.get(output)).sum::<usize>();
        total + if read.get(choose_deep) { read.get(tail) } else { 0 }
    });
    for &output in outputs.iter().rev() {
        world.read().get(output);
    }
    world.flush_derivations();

    let mut step = |value: usize| {
        let deep = value % 4 >= 2;
        let mut write = world.write(scope, None);
        write.set(choose_deep, deep);
        write.set(inputs[0], value);
        if value.is_multiple_of(2) {
            world.flush_derivations();
        }
        let selected = if deep { value + 4 } else { 0 };
        assert_eq!(world.read().get(joined), value * OUTPUTS + (0..OUTPUTS).sum::<usize>() + selected);
        world.flush_derivations();
    };
    for value in 0..16 {
        step(value);
    }
    ALLOCATIONS.set(Some(0));
    for value in 16..528 {
        step(value);
    }
    assert_eq!(ALLOCATIONS.replace(None), Some(0));
    assert!(world.validate_integrity());
}

#[global_allocator]
static ALLOCATOR: BufferAllocator = BufferAllocator;

#[test]
fn memo_with_reuses_the_initial_allocation_during_recomputation() {
    struct Buffer(Vec<u32>);

    let mut world = ReactiveWorld::new();
    let scope = world.root_scope();
    let mut build = world.build(scope, None);
    let length = build.signal(1_u32);
    let buffer = Vec::<u32>::with_capacity(4096);
    let address = buffer.as_ptr().addr();
    let capacity = buffer.capacity();
    let memo = build.memo_with(Buffer(buffer), move |read, buffer| {
        buffer.0.clear();
        buffer.0.extend(0..read.get(length));
        true
    });
    BUFFER.store(address, Relaxed);
    let mut write = world.write(scope, None);
    for next in 1..=1024 {
        write.set(length, next);
        write.with(memo, |buffer| {
            assert_eq!((buffer.0.as_ptr().addr(), buffer.0.capacity()), (address, capacity));
            assert_eq!(buffer.0.last(), Some(&(next - 1)));
        });
    }
    BUFFER.store(0, Relaxed);
    assert_eq!(STORAGE_CHANGES.load(Relaxed), 0);
}
