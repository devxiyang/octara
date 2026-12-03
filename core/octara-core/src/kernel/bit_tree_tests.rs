use super::*;
use crate::kernel::test_support::{OracleRng, STEPS};
use core::hint::black_box;
use std::collections::BTreeSet;
use std::time::Instant;

#[test]
fn differential_oracle() {
    let mut rng = OracleRng::new(0xcb4f_3962);
    let mut actual = BitTree64::default();
    let mut expected = BTreeSet::new();
    for step in 0..STEPS {
        let slot = match rng.index(4) {
            0 => rng.index(256),
            1 => rng.index(BLOCK_SLOTS),
            2 => BLOCK_SLOTS + rng.index(5 * BLOCK_SLOTS),
            _ => usize::MAX - rng.index(256),
        };
        match rng.index(8) {
            0..=2 => assert_eq!(actual.insert(slot), expected.insert(slot)),
            3 => assert_eq!(actual.remove(slot), expected.remove(&slot)),
            4 => assert_eq!(actual.contains(slot), expected.contains(&slot)),
            5 => {
                let mut other = BitTree64::default();
                let other_slots = [slot, slot.saturating_sub(1), rng.index(BLOCK_SLOTS)];
                for value in other_slots {
                    other.insert(value);
                }
                assert!(
                    actual
                        .intersection_words(&other)
                        .all(|(word, lanes)| { bits(lanes).all(|bit| expected.contains(&(word * FANOUT + bit))) })
                );
                assert_eq!(
                    actual.intersection_words(&other).map(|(_, value)| value.count_ones()).sum::<u32>(),
                    BTreeSet::from(other_slots).intersection(&expected).count() as u32
                );
                actual.union_with(&other);
                expected.extend(other_slots);
            }
            6 if step % 233 == 0 => {
                actual.clear();
                expected.clear();
            }
            _ => assert_eq!(actual.next_set(slot), expected.range(slot..).next().copied()),
        }
        assert_eq!(actual.is_empty(), expected.is_empty());
        if step % 509 == 0 {
            assert!(actual.iter().eq(expected.iter().copied()));
        }
    }
    assert!(actual.iter().eq(expected.iter().copied()));
}

#[test]
#[ignore = "release benchmark, run with --release --ignored --nocapture"]
fn bench_sparse_bit_successor() {
    let mut tree = BitTree64::default();
    let mut words = [0u64; LEAF_WORDS];
    for slot in (4095..BLOCK_SLOTS).step_by(4103) {
        tree.insert(slot);
        words[slot / FANOUT] |= bit(slot);
    }
    let start_slots: Vec<_> = (0..300_000).map(|i| i * 79_919 % BLOCK_SLOTS).collect();
    let measure = |next: &mut dyn FnMut(usize) -> Option<usize>| {
        let start = Instant::now();
        let mut checksum = 0usize;
        for &slot in black_box(&start_slots) {
            checksum = checksum.wrapping_add(black_box(next(slot)).unwrap_or(0));
        }
        (start.elapsed(), checksum)
    };
    let (tree_time, actual) = measure(&mut |slot| tree.next_set(slot));
    let (word_time, expected) = measure(&mut |slot| {
        let first_word = slot / FANOUT;
        let first = words[first_word] & (u64::MAX << (slot % FANOUT));
        core::iter::once(first)
            .chain(words[first_word + 1..].iter().copied())
            .enumerate()
            .find(|&(_, lanes)| lanes != 0)
            .map(|(offset, lanes)| (first_word + offset) * FANOUT + lanes.trailing_zeros() as usize)
    });
    assert_eq!(actual, expected);
    std::eprintln!(
        "BitTree64 sparse successor: {tree_time:?}, flat words {word_time:?}, {:.2}x",
        word_time.as_secs_f64() / tree_time.as_secs_f64()
    );
}
