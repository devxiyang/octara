//! Typed, bounded destructor handoff for a background worker.

use crate::{ShadowConsumer, ShadowProducer, ShadowRing128};
use core::mem::{align_of, size_of};

/// Pair a producer with the worker that will run its destructors.
///
/// The caller owns worker scheduling. Move the worker to a background executor
/// or drain it inline in a deterministic executor. Stop submissions and drain
/// the queue on that executor before shutting it down.
pub fn lazy_drop<T: Send, const N: usize>() -> (LazyDrop<T, N>, DropWorker<T, N>) {
    let (producer, consumer) = ShadowRing128::new().split();
    (LazyDrop(producer), DropWorker(consumer))
}

/// Producer for a typed destructor queue. Submission takes no allocations.
#[repr(transparent)]
pub struct LazyDrop<T, const N: usize>(ShadowProducer<T, N>);

impl<T, const N: usize> LazyDrop<T, N> {
    /// Detach ownership and leave destruction to the worker.
    ///
    /// If the queue is saturated, return the value so the caller can choose
    /// when and where to retry or drop it.
    pub fn try_defer(&mut self, value: T) -> Result<(), T> {
        self.0.try_push(value)
    }
}

/// Worker endpoint that runs deferred destructors on its current thread.
#[repr(transparent)]
pub struct DropWorker<T, const N: usize>(ShadowConsumer<T, N>);

const _: () = {
    assert!(size_of::<LazyDrop<u64, 8>>() == size_of::<ShadowProducer<u64, 8>>());
    assert!(align_of::<LazyDrop<u64, 8>>() == align_of::<ShadowProducer<u64, 8>>());
    assert!(size_of::<DropWorker<u64, 8>>() == size_of::<ShadowConsumer<u64, 8>>());
    assert!(align_of::<DropWorker<u64, 8>>() == align_of::<ShadowConsumer<u64, 8>>());
};

impl<T, const N: usize> DropWorker<T, N> {
    /// Drop up to `limit` queued values and return the number processed.
    pub fn drain(&mut self, limit: usize) -> usize {
        for count in 0..limit {
            let Some(value) = self.0.try_pop() else { return count };
            drop(value);
        }
        limit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{OracleRng, STEPS};
    use alloc::boxed::Box;
    use alloc::collections::VecDeque;
    use alloc::sync::Arc;
    use alloc::vec::Vec;
    use core::hint::black_box;
    use std::sync::Mutex;
    use std::time::Instant;

    #[test]
    fn differential_deferred_drop_order() {
        struct Tracked<'a>(&'a Mutex<Vec<usize>>, usize);
        impl Drop for Tracked<'_> {
            fn drop(&mut self) {
                self.0.lock().unwrap().push(self.1);
            }
        }

        const CAPACITY: usize = 32;
        let dropped = Mutex::new(Vec::new());
        let (mut queue, mut worker) = lazy_drop::<_, CAPACITY>();
        let mut expected = VecDeque::new();
        let mut rng = OracleRng::new(0x2c30_7de0_085b_64cf);
        for index in 0..STEPS {
            let seed = rng.next();
            if seed & 15 < 13 {
                let result = queue.try_defer(Tracked(&dropped, index));
                if expected.len() < CAPACITY {
                    assert!(result.is_ok());
                    expected.push_back(index);
                    assert!(dropped.lock().unwrap().is_empty());
                } else {
                    drop(result.err().unwrap());
                    assert_eq!(*dropped.lock().unwrap(), [index]);
                }
            } else {
                let limit = (seed >> 4) as usize & 15;
                let count = limit.min(expected.len());
                assert_eq!(worker.drain(limit), count);
                assert!(dropped.lock().unwrap().iter().copied().eq(expected.drain(..count)));
            }
            dropped.lock().unwrap().clear();
        }
        assert_eq!(worker.drain(usize::MAX), expected.len());
        assert!(dropped.lock().unwrap().iter().copied().eq(expected));
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn destructor_runs_on_worker() {
        use std::{sync::mpsc, thread};

        struct Tracked(mpsc::Sender<thread::ThreadId>);
        impl Drop for Tracked {
            fn drop(&mut self) {
                self.0.send(thread::current().id()).unwrap();
            }
        }

        let (mut queue, mut worker) = lazy_drop::<_, 2>();
        let (send, receive) = mpsc::channel();
        assert!(queue.try_defer(Tracked(send)).is_ok());
        assert_eq!(receive.try_recv(), Err(mpsc::TryRecvError::Empty));
        let background = thread::spawn(move || {
            assert_eq!(worker.drain(1), 1);
            thread::current().id()
        });
        let worker_id = background.join().unwrap();
        assert_eq!(receive.recv().unwrap(), worker_id);
        assert_ne!(worker_id, thread::current().id());
    }

    #[test]
    #[ignore = "microbenchmark, run in release mode with --ignored --nocapture"]
    fn lazy_drop_submission_vs_inline_destructor() {
        const BATCH: usize = 32;
        const SAMPLES: u32 = 500;
        fn work() -> Vec<Vec<Arc<[u8; 128]>>> {
            (0..BATCH).map(|row| (0..64).map(|col| Arc::from(Box::new([row as u8 ^ col; 128]))).collect()).collect()
        }
        let (mut queue, mut worker) = lazy_drop::<_, BATCH>();
        let mut deferred = std::time::Duration::ZERO;
        let mut inline = std::time::Duration::ZERO;
        for _ in 0..SAMPLES {
            let payloads = black_box(work());
            let start = Instant::now();
            for payload in payloads {
                assert!(queue.try_defer(payload).is_ok());
            }
            deferred += start.elapsed();
            assert_eq!(worker.drain(BATCH), BATCH);

            let payloads = black_box(work());
            let start = Instant::now();
            for payload in payloads {
                drop(payload);
            }
            inline += start.elapsed();
        }
        let payloads = SAMPLES * BATCH as u32;
        std::eprintln!(
            "per payload on submitting thread: deferred {:?}, inline {:?}, {:.2}x",
            deferred / payloads,
            inline / payloads,
            inline.as_secs_f64() / deferred.as_secs_f64()
        );
    }
}
