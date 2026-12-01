//! A bounded SPSC queue with independent cache lines for published cursors.

use crate::CachePadded;
use alloc::sync::Arc;
use core::cell::UnsafeCell;
use core::mem::{MaybeUninit, align_of, offset_of, size_of};
use core::ptr;
use core::sync::atomic::{AtomicUsize, Ordering};

type Slot<T> = UnsafeCell<MaybeUninit<T>>;

/// A lock-free single-producer, single-consumer ring with `N` usable slots.
///
/// `N` must be a nonzero power of two. Allocate and split the ring during setup,
/// then move the two endpoints to their respective threads. The queue takes no
/// locks and allocates no memory during message transfer.
pub struct ShadowRing128<T, const N: usize>(Arc<Shared<T, N>>);

#[repr(C)]
struct Shared<T, const N: usize> {
    head: CachePadded<AtomicUsize>,
    tail: CachePadded<AtomicUsize>,
    slots: [Slot<T>; N],
}

const _: () = {
    type Ring = Shared<u64, 8>;
    assert!(align_of::<Ring>() == 128 && size_of::<Ring>() == 384);
    assert!(offset_of!(Ring, head) == 0);
    assert!(offset_of!(Ring, tail) == 128);
    assert!(offset_of!(Ring, slots) == 256);
};

// SAFETY: split creates exactly one endpoint of each kind. A slot is written
// only by the producer and read only by the consumer, with ownership exchanged
// through release/acquire on the cursors. No references to T cross threads.
unsafe impl<T: Send, const N: usize> Sync for Shared<T, N> {}

impl<T, const N: usize> Default for ShadowRing128<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, const N: usize> ShadowRing128<T, N> {
    /// Allocate the ring's payload slots.
    pub fn new() -> Self {
        const { assert!(N.is_power_of_two() && N <= isize::MAX as usize, "invalid SPSC capacity") };
        let mut ring = Arc::<Shared<T, N>>::new_uninit();
        let storage = Arc::get_mut(&mut ring).unwrap().as_mut_ptr();
        // SAFETY: This is the ring's only owner. Initialize both cursors in
        // place. Slots contain MaybeUninit<T>, so their bytes may stay uninitialized.
        unsafe {
            ptr::addr_of_mut!((*storage).head).write(CachePadded::new(AtomicUsize::new(0)));
            ptr::addr_of_mut!((*storage).tail).write(CachePadded::new(AtomicUsize::new(0)));
            Self(ring.assume_init())
        }
    }

    /// Move into independently owned producer and consumer endpoints.
    pub fn split(self) -> (ShadowProducer<T, N>, ShadowConsumer<T, N>) {
        let ring = self.0;
        let head = ring.head.load(Ordering::Relaxed);
        let tail = ring.tail.load(Ordering::Relaxed);
        (ShadowProducer { ring: Arc::clone(&ring), head, cached_tail: tail }, ShadowConsumer { ring, tail, cached_head: head })
    }
}

/// Exclusive writing endpoint. Retains pending values until both endpoints drop.
pub struct ShadowProducer<T, const N: usize> {
    ring: Arc<Shared<T, N>>,
    head: usize,
    cached_tail: usize,
}

impl<T, const N: usize> ShadowProducer<T, N> {
    /// Enqueue one value or return it if all slots are occupied.
    pub fn try_push(&mut self, value: T) -> Result<(), T> {
        if self.head.wrapping_sub(self.cached_tail) == N {
            let tail = self.ring.tail.load(Ordering::Acquire);
            if self.head.wrapping_sub(tail) == N {
                return Err(value);
            }
            self.cached_tail = tail;
        }
        let slot = &self.ring.slots[self.head & (N - 1)];
        // SAFETY: The cached tail and its acquire load ensure that the slot
        // is free and the consumer has finished reading any previous value.
        unsafe { (*slot.get()).write(value) };
        self.head = self.head.wrapping_add(1);
        self.ring.head.store(self.head, Ordering::Release);
        Ok(())
    }
}

/// Exclusive reading endpoint. Retains pending values until both endpoints drop.
pub struct ShadowConsumer<T, const N: usize> {
    ring: Arc<Shared<T, N>>,
    tail: usize,
    cached_head: usize,
}

impl<T, const N: usize> ShadowConsumer<T, N> {
    /// Dequeue one value or return `None` if the ring is empty.
    pub fn try_pop(&mut self) -> Option<T> {
        if self.tail == self.cached_head {
            let head = self.ring.head.load(Ordering::Acquire);
            if self.tail == head {
                return None;
            }
            self.cached_head = head;
        }
        let slot = &self.ring.slots[self.tail & (N - 1)];
        // SAFETY: The cached head and its acquire load ensure the producer
        // initialized this slot and cannot reuse it until the tail advances.
        let value = unsafe { (*slot.get()).assume_init_read() };
        self.tail = self.tail.wrapping_add(1);
        self.ring.tail.store(self.tail, Ordering::Release);
        Some(value)
    }
}

impl<T, const N: usize> Drop for Shared<T, N> {
    fn drop(&mut self) {
        let head = *self.head.get_mut();
        let tail = *self.tail.get_mut();
        let unread = head.wrapping_sub(tail);
        let (before, from_tail) = self.slots.split_at_mut(tail & (N - 1));
        let first = unread.min(from_tail.len());
        // These are the two live spans. Declare the wraparound span first so
        // it still gets dropped if a destructor in the first span panics.
        let _wraparound = LiveSlots(&mut before[..unread - first]);
        let _first = LiveSlots(&mut from_tail[..first]);
    }
}

struct LiveSlots<'a, T>(&'a mut [Slot<T>]);

impl<T> Drop for LiveSlots<'_, T> {
    fn drop(&mut self) {
        let live = ptr::slice_from_raw_parts_mut(self.0.as_mut_ptr().cast::<T>(), self.0.len());
        // SAFETY: The slice contains only unread, initialized slots and both
        // endpoints are gone. Slot<T> has the same layout as T.
        unsafe { ptr::drop_in_place(live) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{OracleRng, STEPS};
    #[cfg(not(target_arch = "wasm32"))]
    use alloc::boxed::Box;
    use alloc::collections::VecDeque;
    use core::hint::black_box;
    use std::time::Instant;

    #[test]
    fn differential_ring_operations() {
        fn check<const N: usize>(seed: u64) {
            let mut rng = OracleRng::new(seed);
            let mut ring = ShadowRing128::<_, N>::new();
            // Exercise wrapping cursors in addition to wrapping buffer indices.
            let shared = Arc::get_mut(&mut ring.0).unwrap();
            *shared.head.get_mut() = usize::MAX - 20;
            *shared.tail.get_mut() = usize::MAX - 20;
            let (mut producer, mut consumer) = ring.split();
            let mut expected = VecDeque::new();
            for value in 0..STEPS {
                if rng.next() & 7 < 5 {
                    let result = if expected.len() == N {
                        Err(value)
                    } else {
                        expected.push_back(value);
                        Ok(())
                    };
                    assert_eq!(producer.try_push(value), result);
                } else {
                    assert_eq!(consumer.try_pop(), expected.pop_front());
                }
            }
            for value in expected {
                assert_eq!(consumer.try_pop(), Some(value));
            }
            assert_eq!(consumer.try_pop(), None);
        }

        check::<1>(0x76a3_ae26_587d_d4c9);
        check::<64>(0xbfbe_0b1a_1ddf_d73a);
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn concurrent_fifo_transfer() {
        const MESSAGES: u32 = 100_000;
        let (mut producer, mut consumer) = ShadowRing128::<Box<u32>, 64>::new().split();
        let writer = std::thread::spawn(move || {
            for index in 0..MESSAGES {
                let mut value = Box::new(index ^ 0x1a16_802f);
                while let Err(returned) = producer.try_push(value) {
                    value = returned;
                    core::hint::spin_loop();
                }
            }
        });
        for index in 0..MESSAGES {
            let value = loop {
                if let Some(value) = consumer.try_pop() {
                    break value;
                }
                core::hint::spin_loop();
            };
            assert_eq!(*value, index ^ 0x1a16_802f);
        }
        writer.join().unwrap();
        assert!(consumer.try_pop().is_none());
    }

    #[test]
    fn pending_values_are_dropped_once() {
        struct Tracked<'a>(&'a AtomicUsize);
        impl Drop for Tracked<'_> {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let drops = AtomicUsize::new(0);
        let (mut producer, mut consumer) = ShadowRing128::<_, 4>::new().split();
        for _ in 0..3 {
            assert!(producer.try_push(Tracked(&drops)).is_ok());
        }
        drop(consumer.try_pop());
        for _ in 0..2 {
            assert!(producer.try_push(Tracked(&drops)).is_ok());
        }
        drop(producer);
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        drop(consumer);
        assert_eq!(drops.load(Ordering::Relaxed), 5);
    }

    #[test]
    #[ignore = "microbenchmark, run in release mode with --ignored --nocapture"]
    fn shadow_ring_vs_channels() {
        const CAPACITY: usize = 256;
        const BATCHES: u32 = 20_000;
        const MESSAGES: u32 = BATCHES * CAPACITY as u32;

        fn measure(mut send: impl FnMut(u32), mut receive: impl FnMut() -> u32) -> std::time::Duration {
            let start = Instant::now();
            for batch in 0..BATCHES {
                for index in 0..CAPACITY as u32 {
                    send(black_box(batch ^ index));
                }
                for _ in 0..CAPACITY {
                    black_box(receive());
                }
            }
            start.elapsed()
        }

        let (mut producer, mut consumer) = ShadowRing128::<_, CAPACITY>::new().split();
        let ring = measure(|value| producer.try_push(value).unwrap(), || consumer.try_pop().unwrap());
        let (send, receive) = std::sync::mpsc::channel();
        let unbounded = measure(|value| send.send(value).unwrap(), || receive.try_recv().unwrap());
        let (send, receive) = std::sync::mpsc::sync_channel(CAPACITY);
        let bounded = measure(|value| send.try_send(value).unwrap(), || receive.try_recv().unwrap());
        std::eprintln!(
            "transfer per message: ShadowRing128 {:?}, bounded channel {:?} ({:.2}x), unbounded channel {:?} ({:.2}x)",
            ring / MESSAGES,
            bounded / MESSAGES,
            bounded.as_secs_f64() / ring.as_secs_f64(),
            unbounded / MESSAGES,
            unbounded.as_secs_f64() / ring.as_secs_f64()
        );
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    #[ignore = "microbenchmark, run in release mode with --ignored --nocapture"]
    fn shadow_ring_cross_thread() {
        const CAPACITY: usize = 256;
        const MESSAGES: u32 = 2_000_000;

        fn measure(mut send: impl FnMut(u32) -> bool + Send, mut recv: impl FnMut() -> Option<u32>) -> std::time::Duration {
            let start = Instant::now();
            std::thread::scope(|scope| {
                scope.spawn(move || {
                    for index in 0..MESSAGES {
                        while !send(black_box(index)) {
                            core::hint::spin_loop();
                        }
                    }
                });
                for _ in 0..MESSAGES {
                    loop {
                        if let Some(value) = recv() {
                            black_box(value);
                            break;
                        }
                        core::hint::spin_loop();
                    }
                }
            });
            start.elapsed()
        }

        let (mut producer, mut consumer) = ShadowRing128::<_, CAPACITY>::new().split();
        let ring = measure(|value| producer.try_push(value).is_ok(), || consumer.try_pop());
        let (send, recv) = std::sync::mpsc::sync_channel(CAPACITY);
        let bounded = measure(|value| send.try_send(value).is_ok(), || recv.try_recv().ok());
        std::eprintln!(
            "cross-thread transfer per message: ShadowRing128 {:?}, bounded channel {:?}, {:.2}x",
            ring / MESSAGES,
            bounded / MESSAGES,
            bounded.as_secs_f64() / ring.as_secs_f64()
        );
    }
}
