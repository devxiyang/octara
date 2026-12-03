//! Rust allocator for the isolated window probe build.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_int, c_void};
use std::io::{self, Write};
use std::mem::MaybeUninit;
use std::sync::OnceLock;

const MAX_STACKS: usize = 512;
const MAX_DEPTH: usize = 24;

#[derive(Clone, Copy)]
struct Stack {
    bytes: usize,
    depth: usize,
    addresses: [usize; MAX_DEPTH],
}

impl Stack {
    const EMPTY: Self = Self { bytes: 0, depth: 0, addresses: [0; MAX_DEPTH] };
}

thread_local! {
    static COUNT: Cell<Option<u64>> = const { Cell::new(None) };
    static FRAME: Cell<u64> = const { Cell::new(0) };
    static CAPTURE_STACKS: Cell<bool> = const { Cell::new(false) };
    static STACKS: RefCell<[Stack; MAX_STACKS]> = const { RefCell::new([Stack::EMPTY; MAX_STACKS]) };
}

unsafe extern "C" {
    fn backtrace(addresses: *mut *mut c_void, length: c_int) -> c_int;
    fn dladdr(address: *const c_void, image: *mut Image) -> c_int;
}

#[repr(C)]
struct Image {
    filename: *const c_char,
    base: *const c_void,
    symbol_name: *const c_char,
    symbol: *const c_void,
}

struct CountingAllocator;

fn count(bytes: usize) {
    let _ = COUNT.try_with(|counter| {
        let Some(count) = counter.take() else { return };
        if CAPTURE_STACKS.get() && (count as usize) < MAX_STACKS {
            let mut addresses = [std::ptr::null_mut(); MAX_DEPTH];
            // SAFETY: The buffer has room for MAX_DEPTH pointers and is written synchronously.
            let depth = unsafe { backtrace(addresses.as_mut_ptr(), MAX_DEPTH as c_int) }.max(0) as usize;
            STACKS.with(|stacks| {
                stacks.borrow_mut()[count as usize] = Stack { bytes, depth, addresses: addresses.map(|pointer| pointer as usize) };
            });
        }
        counter.set(Some(count.saturating_add(1)));
    });
}

// SAFETY: Allocation and deallocation are forwarded to the same allocator.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(size);
        unsafe { System.realloc(ptr, layout, size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

#[unsafe(no_mangle)]
extern "C" fn octara_probe_begin() {
    static STACK_FRAME: OnceLock<Option<u64>> = OnceLock::new();
    let requested = STACK_FRAME.get_or_init(|| std::env::var("OCTARA_PROBE_STACK_FRAME").ok()?.parse().ok());
    FRAME.update(|frame| frame + 1);
    CAPTURE_STACKS.set(*requested == Some(FRAME.get()));
    COUNT.set(Some(0));
}

#[unsafe(no_mangle)]
extern "C" fn octara_probe_end(section: u32) {
    let Some(count) = COUNT.take() else { return };
    let frame = FRAME.get();
    let time = objc2_quartz_core::CACurrentMediaTime();
    let mut log = io::stderr().lock();
    let _ = writeln!(log, "{{\"event\":\"allocation\",\"section\":{section},\"frame\":{frame},\"count\":{count},\"time_s\":{time}}}");
    if !CAPTURE_STACKS.replace(false) {
        return;
    }
    let mut image = MaybeUninit::<Image>::uninit();
    // SAFETY: The probe function is linked into the executable. dladdr initializes
    // the output structure on success.
    let found = unsafe { dladdr(octara_probe_begin as *const c_void, image.as_mut_ptr()) };
    if found == 0 {
        return;
    }
    // SAFETY: A successful dladdr call initialized the result.
    let base = unsafe { image.assume_init() }.base as usize;
    STACKS.with(|stacks| {
        for stack in &stacks.borrow()[..(count as usize).min(MAX_STACKS)] {
            let _ = write!(
                log,
                "{{\"event\":\"allocation_stack\",\"section\":{section},\"frame\":{frame},\"base\":{base},\"bytes\":{},\"addresses\":[",
                stack.bytes
            );
            for (index, address) in stack.addresses[..stack.depth].iter().enumerate() {
                if index > 0 {
                    let _ = write!(log, ",");
                }
                let _ = write!(log, "{address}");
            }
            let _ = writeln!(log, "]}}");
        }
    });
}
