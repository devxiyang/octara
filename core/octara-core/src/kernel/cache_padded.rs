use core::ops::{Deref, DerefMut};

/// Places a value on its own 128-byte cache line on Apple Silicon.
#[repr(C, align(128))]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CachePadded<T>(T);

impl<T> CachePadded<T> {
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    pub fn into_inner(self) -> T {
        self.0
    }
}

impl<T> Deref for CachePadded<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> DerefMut for CachePadded<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

const _: () = {
    assert!(size_of::<CachePadded<u64>>() == 128);
    assert!(align_of::<CachePadded<u64>>() == 128);
    assert!(size_of::<CachePadded<[u8; 129]>>() == 256);
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel::test_support::{OracleRng, STEPS};
    use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    use std::thread;
    use std::time::Instant;

    #[test]
    fn differential_oracle() {
        let mut rng = OracleRng::new(0x6872_aa39);
        let mut values = [0u64; 16];
        let mut padded = values.map(CachePadded::new);
        for _ in 0..STEPS {
            let index = rng.index(values.len());
            let value = rng.next();
            match value % 3 {
                0 => {
                    values[index] = value;
                    *padded[index] = value;
                }
                1 => {
                    values[index] ^= value;
                    *padded[index] ^= value;
                }
                _ => assert_eq!(padded[index].into_inner(), values[index]),
            }
            assert_eq!((*padded[index], *padded[0]), (values[index], values[0]));
        }
        assert_eq!(padded.map(CachePadded::into_inner), values);
        assert_eq!(padded.as_ptr().addr() % 128, 0);
    }

    #[test]
    #[ignore = "release benchmark, run with --release --ignored --nocapture"]
    fn bench_cache_padding() {
        const WRITES: usize = 3_000_000;
        fn run(counters: [&AtomicUsize; 4]) -> std::time::Duration {
            let ready = std::sync::Barrier::new(counters.len());
            let start = Instant::now();
            thread::scope(|scope| {
                for counter in counters {
                    let ready = &ready;
                    scope.spawn(move || {
                        ready.wait();
                        for _ in 0..WRITES {
                            counter.fetch_add(1, Relaxed);
                        }
                    });
                }
            });
            assert_eq!(counters.map(|counter| counter.load(Relaxed)), [WRITES; 4]);
            start.elapsed()
        }
        let dense = run([const { AtomicUsize::new(0) }; 4].each_ref());
        let padded = run([const { CachePadded::new(AtomicUsize::new(0)) }; 4].each_ref().map(|counter| &**counter));
        std::eprintln!(
            "CachePadded concurrent increments: dense {dense:?}, padded {padded:?}, {:.2}x",
            dense.as_secs_f64() / padded.as_secs_f64()
        );
    }
}
