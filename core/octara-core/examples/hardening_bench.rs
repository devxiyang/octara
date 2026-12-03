//! Release measurements for the timer, delta, membership and prefetch paths.

use octara_core::kernel::{BinaryFuse8, DeltaRead, DeltaRing, TimingWheel, prefetch_read};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    hint::black_box,
    time::{Duration, Instant},
};

const TIMERS: usize = 32_768;
const EVENTS: usize = 1_024;
const QUERIES: usize = 100_000;

fn measure(mut sample: impl FnMut()) -> Duration {
    let mut times = [Duration::ZERO; 7];
    sample();
    for elapsed in &mut times {
        let start = Instant::now();
        sample();
        *elapsed = start.elapsed();
    }
    times.sort_unstable();
    times[times.len() / 2]
}

fn compare(name: &str, baseline: Duration, optimized: Duration) {
    println!(
        "{name}: {:.3} ms reference, {:.3} ms optimized, {:.2}x",
        baseline.as_secs_f64() * 1_000.0,
        optimized.as_secs_f64() * 1_000.0,
        baseline.as_secs_f64() / optimized.as_secs_f64(),
    );
}

fn timers() {
    let deadlines: Vec<_> = (0..TIMERS as u64).map(|index| (index * 997) % 60_000).collect();
    let mut wheel = TimingWheel::with_capacity(0, TIMERS, 0);
    let mut map = BTreeMap::new();
    let mut ids = Vec::with_capacity(TIMERS);
    let mut now = 0;
    let reference = measure(|| {
        for (index, &deadline) in deadlines.iter().enumerate() {
            map.insert((deadline, index), index);
        }
        for (index, &deadline) in deadlines.iter().enumerate().step_by(2) {
            black_box(map.remove(&(deadline, index)));
        }
        while let Some(item) = map.pop_first() {
            black_box(item);
        }
    });
    let optimized = measure(|| {
        for (index, &deadline) in deadlines.iter().enumerate() {
            ids.push(wheel.insert(now + deadline, 0, index));
        }
        for &id in ids.iter().step_by(2) {
            black_box(wheel.cancel(id));
        }
        ids.clear();
        now += 60_000;
        while let Some(item) = wheel.pop_due(now) {
            black_box(item);
        }
    });
    compare("Short timer insertion, cancellation and delivery", reference, optimized);
}

fn deltas() {
    let mut ring = DeltaRing::new(EVENTS);
    let mut history = VecDeque::with_capacity(EVENTS);
    for event in 1..=EVENTS as u64 {
        history.push_back((event, event));
        ring.push(event);
    }
    let reference = measure(|| {
        for step in 0..QUERIES {
            let cursor = black_box(EVENTS as u64 - (step % 4) as u64);
            let values = history.iter().filter(|(seq, _)| *seq > cursor).map(|&(_, value)| value);
            black_box(values.sum::<u64>());
        }
    });
    let optimized = measure(|| {
        for step in 0..QUERIES {
            let cursor = black_box(EVENTS as u64 - (step % 4) as u64);
            let DeltaRead::Items(items) = ring.read(cursor) else { unreachable!("retained history") };
            black_box(items.map(|(_, &value)| value).sum::<u64>());
        }
    });
    compare("Independent cursor reads against an ordered history scan", reference, optimized);
}

fn membership() {
    let keys = 0..QUERIES as u64;
    let exact: HashSet<_> = keys.clone().collect();
    let filter = BinaryFuse8::new(keys).unwrap();
    let reference = measure(|| {
        for query in QUERIES as u64..2 * QUERIES as u64 {
            black_box(exact.contains(&black_box(query)));
        }
    });
    let optimized = measure(|| {
        for query in QUERIES as u64..2 * QUERIES as u64 {
            black_box(filter.may_contain(black_box(query)));
        }
    });
    compare("Static misses against HashSet", reference, optimized);
}

fn prefetch() {
    #[repr(align(128))]
    struct Line(u64);
    let data: Vec<_> = (0..524_288).map(Line).collect();
    let indices: Vec<_> = (0..QUERIES).map(|index| (index.wrapping_mul(131_593) ^ (index >> 4)) & (data.len() - 1)).collect();
    let read = |ahead: bool| {
        let mut sum = 0;
        for (i, &index) in indices.iter().enumerate() {
            if ahead && let Some(&future) = indices.get(i + 4) {
                prefetch_read(&data[future]);
            }
            sum ^= data[index].0;
        }
        black_box(sum)
    };
    assert_eq!(read(false), read(true));
    compare(
        "Four-entry lookahead over a 64 MiB indexed column",
        measure(|| {
            read(false);
        }),
        measure(|| {
            read(true);
        }),
    );
}

fn main() {
    timers();
    deltas();
    membership();
    prefetch();
}
