//! Reusable aligned scratch storage for one frame on one thread.

use alloc::boxed::Box;
use core::alloc::Layout;
use core::cell::{Cell, UnsafeCell};
use core::marker::PhantomData;
use core::mem::{MaybeUninit, align_of, size_of, take};
use core::ops::{Deref, DerefMut};
use core::ptr::{self, NonNull};
use core::slice;

/// Scratch bytes in one aligned arena page.
pub const FRAME_PAGE_SIZE: usize = 16 * 1024;

#[repr(C, align(16384))]
struct Page(MaybeUninit<[u8; FRAME_PAGE_SIZE]>);

const _: () = {
    assert!(size_of::<Page>() == FRAME_PAGE_SIZE);
    assert!(align_of::<Page>() == FRAME_PAGE_SIZE);
};

/// Reusable aligned scratch storage with a linear allocation cursor.
///
/// Each arena belongs to one thread at a time. Its vectors borrow it, so resetting
/// the arena requires finishing all of the frame's vectors first.
pub struct FrameBump {
    pages: Box<[UnsafeCell<Page>]>,
    #[cfg(all(
        unix,
        target_pointer_width = "64",
        feature = "vm-arena",
        any(
            target_vendor = "apple",
            target_os = "linux",
            target_os = "android",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        )
    ))]
    vm: Option<crate::VmArena>,
    capacity: usize,
    cursor: Cell<usize>,
}

impl Default for FrameBump {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameBump {
    /// Prepares a 16 KiB-aligned arena for reuse across frames.
    ///
    /// Native VM backing reserves 64 MiB and commits pages as vectors are
    /// reserved. Growth within that extent preserves the backing address.
    pub fn new() -> Self {
        #[cfg(all(
            unix,
            target_pointer_width = "64",
            feature = "vm-arena",
            any(
                target_vendor = "apple",
                target_os = "linux",
                target_os = "android",
                target_os = "freebsd",
                target_os = "openbsd",
                target_os = "netbsd",
                target_os = "dragonfly"
            )
        ))]
        if let Some(vm) = crate::VmArena::reserve(64 * 1024 * 1024) {
            return Self { pages: Box::default(), vm: Some(vm), capacity: FRAME_PAGE_SIZE, cursor: Cell::new(0) };
        }
        Self {
            pages: Self::allocate(1),
            #[cfg(all(
                unix,
                target_pointer_width = "64",
                feature = "vm-arena",
                any(
                    target_vendor = "apple",
                    target_os = "linux",
                    target_os = "android",
                    target_os = "freebsd",
                    target_os = "openbsd",
                    target_os = "netbsd",
                    target_os = "dragonfly"
                )
            ))]
            vm: None,
            capacity: FRAME_PAGE_SIZE,
            cursor: Cell::new(0),
        }
    }

    fn allocate(count: usize) -> Box<[UnsafeCell<Page>]> {
        let pages = Box::<[UnsafeCell<Page>]>::new_uninit_slice(count);
        // SAFETY: Each page consists entirely of MaybeUninit bytes. UnsafeCell
        // preserves that layout and imposes no additional validity constraint.
        unsafe { pages.assume_init() }
    }

    /// The total number of byte positions in the backing storage.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Ensure there is room for at least `bytes` of scratch after a reset.
    ///
    /// Previously reserved vectors must be dropped before growing the arena.
    pub fn reserve_capacity(&mut self, bytes: usize) {
        if bytes > self.capacity() {
            let pages = bytes.div_ceil(FRAME_PAGE_SIZE);
            let capacity = pages.checked_mul(FRAME_PAGE_SIZE).expect("frame arena capacity overflow");
            #[cfg(all(
                unix,
                target_pointer_width = "64",
                feature = "vm-arena",
                any(
                    target_vendor = "apple",
                    target_os = "linux",
                    target_os = "android",
                    target_os = "freebsd",
                    target_os = "openbsd",
                    target_os = "netbsd",
                    target_os = "dragonfly"
                )
            ))]
            if let Some(vm) = &self.vm {
                if capacity <= vm.capacity() {
                    self.capacity = capacity;
                    self.reset();
                    return;
                }
                assert_eq!(vm.committed(), 0, "frame arena reservation exhausted");
                self.vm = None;
            }
            self.pages = Self::allocate(pages);
            self.capacity = capacity;
            self.cursor.set(0);
        }
    }

    /// Reuse the page for the next frame.
    pub fn reset(&mut self) {
        self.cursor.set(0);
    }

    /// Reserve a vector with room for exactly `capacity` elements.
    ///
    /// Returns `None` when the layout does not fit in the remaining storage.
    /// Dropping a vector drops its elements, while its bytes stay reserved until reset.
    pub fn try_vec<T>(&self, capacity: usize) -> Option<BumpVec<'_, T>> {
        let layout = Layout::array::<T>(capacity).ok()?;
        let data = if layout.size() == 0 {
            NonNull::dangling()
        } else {
            if layout.align() > FRAME_PAGE_SIZE {
                return None;
            }
            let start = self.cursor.get().next_multiple_of(layout.align());
            let end = start.checked_add(layout.size())?;
            if end > self.capacity() {
                return None;
            }
            #[cfg(all(
                unix,
                target_pointer_width = "64",
                feature = "vm-arena",
                any(
                    target_vendor = "apple",
                    target_os = "linux",
                    target_os = "android",
                    target_os = "freebsd",
                    target_os = "openbsd",
                    target_os = "netbsd",
                    target_os = "dragonfly"
                )
            ))]
            if let Some(vm) = &self.vm {
                if !vm.commit(end) {
                    return None;
                }
                self.cursor.set(end);
                // SAFETY: The committed range is disjoint from all previous allocations.
                let data = unsafe { vm.as_ptr().add(start).cast() };
                return Some(BumpVec { data, len: 0, capacity, frame: PhantomData });
            }
            self.cursor.set(end);
            // SAFETY: The page slice is one allocation of contiguous interior
            // mutable bytes aligned for T. The cursor reserves a disjoint range
            // within that allocation, including when it spans several pages.
            let bytes = self.pages.as_ptr().cast::<u8>().cast_mut();
            unsafe { NonNull::new_unchecked(bytes.add(start).cast()) }
        };
        Some(BumpVec { data, len: 0, capacity, frame: PhantomData })
    }
}

/// A fixed-capacity vector whose elements live in a [`FrameBump`].
pub struct BumpVec<'frame, T> {
    data: NonNull<T>,
    len: usize,
    capacity: usize,
    frame: PhantomData<&'frame mut [T]>,
}

impl<T> BumpVec<'_, T> {
    /// The number of elements reserved in the page for this vector.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Append a value, returning it to the caller when the vector is full.
    pub fn try_push(&mut self, value: T) -> Result<(), T> {
        if self.len == self.capacity {
            return Err(value);
        }
        // SAFETY: The slot is reserved for this vector and still uninitialized.
        unsafe { self.data.as_ptr().add(self.len).write(value) };
        self.len += 1;
        Ok(())
    }

    /// Remove and return the last value.
    pub fn pop(&mut self) -> Option<T> {
        self.len = self.len.checked_sub(1)?;
        // SAFETY: The old last slot was initialized. Reading transfers its
        // value and decreasing len removes the slot from the live slice.
        Some(unsafe { self.data.as_ptr().add(self.len).read() })
    }

    /// Drop the live elements while preserving capacity for reuse.
    pub fn clear(&mut self) {
        let len = take(&mut self.len);
        // SAFETY: Exactly the first len slots are initialized, and setting len
        // to zero before dropping keeps the vector valid if a destructor panics.
        unsafe { ptr::drop_in_place(ptr::slice_from_raw_parts_mut(self.data.as_ptr(), len)) };
    }
}

impl<T> Deref for BumpVec<'_, T> {
    type Target = [T];

    fn deref(&self) -> &Self::Target {
        // SAFETY: Exactly the first len slots are initialized and owned by self.
        unsafe { slice::from_raw_parts(self.data.as_ptr(), self.len) }
    }
}

impl<T> DerefMut for BumpVec<'_, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: The first len slots are initialized and self is exclusively borrowed.
        unsafe { slice::from_raw_parts_mut(self.data.as_ptr(), self.len) }
    }
}

impl<T> Drop for BumpVec<'_, T> {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{OracleRng, STEPS};
    use alloc::vec::Vec;
    use core::hint::black_box;
    use std::time::Instant;

    #[test]
    fn differential_vec_operations() {
        let mut arena = FrameBump::new();
        let mut rng = OracleRng::new(0x6e62_b14b_a3b4_53bf);
        for _ in 0..100 {
            let mut left = arena.try_vec::<u32>(31).unwrap();
            let mut right = arena.try_vec::<u64>(33).unwrap();
            let mut left_ref = Vec::new();
            let mut right_ref = Vec::new();
            for _ in 0..STEPS / 100 {
                let seed = rng.next();
                if seed & 1 == 0 {
                    check_step(&mut left, &mut left_ref, seed, seed as u32);
                } else {
                    check_step(&mut right, &mut right_ref, seed, seed);
                }
                assert_eq!(&*left, &left_ref);
                assert_eq!(&*right, &right_ref);
            }
            drop((left, right));
            arena.reset();
        }
    }

    fn check_step<T: Copy + Eq + core::fmt::Debug>(arena: &mut BumpVec<'_, T>, reference: &mut Vec<T>, seed: u64, value: T) {
        match (seed >> 1) & 31 {
            0 => {
                arena.clear();
                reference.clear();
            }
            1..=7 => assert_eq!(arena.pop(), reference.pop()),
            8 if !reference.is_empty() => {
                let index = (seed >> 8) as usize % reference.len();
                arena[index] = value;
                reference[index] = value;
            }
            _ => {
                let expected = if reference.len() < arena.capacity() {
                    reference.push(value);
                    Ok(())
                } else {
                    Err(value)
                };
                assert_eq!(arena.try_push(value), expected);
            }
        }
    }

    #[test]
    fn alignment_capacity_and_reset() {
        let mut arena = FrameBump::new();
        let page = arena.try_vec::<u8>(FRAME_PAGE_SIZE).unwrap();
        let address = page.as_ptr() as usize;
        assert_eq!(address % FRAME_PAGE_SIZE, 0);
        assert!(arena.try_vec::<u8>(1).is_none());
        assert!(arena.try_vec::<u64>(usize::MAX).is_none());
        assert_eq!(arena.try_vec::<()>(usize::MAX).unwrap().capacity(), usize::MAX);
        drop(page);
        assert!(arena.try_vec::<u8>(1).is_none());
        arena.reset();
        assert_eq!(arena.try_vec::<u8>(3).unwrap().as_ptr() as usize, address);
        assert_eq!(arena.try_vec::<u64>(1).unwrap().as_ptr() as usize, address + 8);
    }

    #[test]
    fn reserved_vectors_span_pages_and_reuse_the_same_addresses() {
        let mut arena = FrameBump::new();
        arena.reserve_capacity(FRAME_PAGE_SIZE * 2 + 1);
        assert_eq!(arena.capacity(), FRAME_PAGE_SIZE * 3);
        let count = FRAME_PAGE_SIZE * 2 / size_of::<u64>();
        let mut words = arena.try_vec(count).unwrap();
        let mut trailing = arena.try_vec::<u8>(1).unwrap();
        for value in 0..count as u64 {
            words.try_push(value).unwrap();
        }
        trailing.try_push(91).unwrap();
        assert_eq!(words.iter().copied().sum::<u64>(), (count * (count - 1) / 2) as u64);
        let start = words.as_ptr() as usize;
        assert_eq!(trailing.as_ptr() as usize, start + 2 * FRAME_PAGE_SIZE);
        drop((words, trailing));
        arena.reset();
        arena.reserve_capacity(FRAME_PAGE_SIZE);
        assert_eq!(arena.try_vec::<u64>(count).unwrap().as_ptr() as usize, start);
    }

    #[cfg(all(target_pointer_width = "64", feature = "vm-arena", any(target_vendor = "apple", target_os = "linux")))]
    #[test]
    fn virtual_growth_keeps_the_same_base_across_frames() {
        let mut arena = FrameBump::new();
        assert!(arena.vm.is_some());
        let before = arena.try_vec::<u64>(1).unwrap().as_ptr();
        arena.reset();
        arena.reserve_capacity(8 * FRAME_PAGE_SIZE);
        let mut words = arena.try_vec::<u64>(5 * FRAME_PAGE_SIZE / size_of::<u64>()).unwrap();
        assert_eq!(words.as_ptr(), before);
        words.try_push(42).unwrap();
        assert_eq!(arena.vm.as_ref().unwrap().committed(), 5 * FRAME_PAGE_SIZE);
        drop(words);
        arena.reset();
        assert_eq!(arena.try_vec::<u64>(1).unwrap().as_ptr(), before);
    }

    #[test]
    fn vector_drops_only_live_elements() {
        struct Tracked<'a>(&'a Cell<u32>);
        impl Drop for Tracked<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }

        let mut arena = FrameBump::new();
        let drops = Cell::new(0);
        let mut values = arena.try_vec(3).unwrap();
        for _ in 0..3 {
            assert!(values.try_push(Tracked(&drops)).is_ok());
        }
        let popped = values.pop().unwrap();
        values.clear();
        assert_eq!(drops.get(), 2);
        assert!(values.try_push(Tracked(&drops)).is_ok());
        drop(values);
        arena.reset();
        assert_eq!(drops.get(), 3);
        drop(popped);
        assert_eq!(drops.get(), 4);
    }

    #[test]
    #[ignore = "microbenchmark, run in release mode with --ignored --nocapture"]
    fn frame_bump_vs_vec() {
        const FRAMES: u32 = 200_000;
        const VECTORS: usize = 12;
        let mut arena = FrameBump::new();
        let start = Instant::now();
        for frame in 0..FRAMES {
            for _ in 0..VECTORS {
                let mut values = arena.try_vec(32).unwrap();
                values.try_push(black_box(frame)).unwrap();
                black_box(&*values);
            }
            arena.reset();
        }
        let bump = start.elapsed();
        let start = Instant::now();
        for frame in 0..FRAMES {
            for _ in 0..VECTORS {
                let mut values = Vec::with_capacity(32);
                values.push(black_box(frame));
                black_box(values.as_slice());
            }
        }
        let heap = start.elapsed();
        std::eprintln!(
            "frame scratch per frame: FrameBump {:?}, fresh Vec {:?}, {:.2}x",
            bump / FRAMES,
            heap / FRAMES,
            heap.as_secs_f64() / bump.as_secs_f64()
        );
    }
}
