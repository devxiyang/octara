use alloc::{boxed::Box, vec::Vec};

/// A bounded, single-owner history with independent reader cursors.
pub struct DeltaRing<T> {
    slots: Box<[Option<T>]>,
    sequence: u64,
    mask: usize,
}

impl<T> DeltaRing<T> {
    /// Allocates all storage up front. Capacity must be a nonzero power of two.
    #[track_caller]
    pub fn new(capacity: usize) -> Self {
        assert!(capacity.is_power_of_two(), "delta ring capacity must be a power of two");
        let slots = core::iter::repeat_with(|| None).take(capacity).collect::<Vec<_>>().into_boxed_slice();
        Self { slots, sequence: 0, mask: capacity - 1 }
    }

    pub fn current_seq(&self) -> u64 {
        self.sequence
    }

    /// Publishes an item and returns its sequence. Sequence zero precedes all items.
    pub fn push(&mut self, item: T) -> u64 {
        let next = self.sequence.checked_add(1).expect("delta ring sequence exhausted");
        let replaced = self.slots[next as usize & self.mask].replace(item);
        self.sequence = next;
        drop(replaced);
        next
    }

    /// Reads after the cursor. On reset, acquire a snapshot before resuming
    /// from its associated sequence.
    pub fn read(&self, last_seen_seq: u64) -> DeltaRead<'_, T> {
        if last_seen_seq > self.sequence || self.sequence - last_seen_seq > self.slots.len() as u64 {
            return DeltaRead::Reset { current_seq: self.sequence };
        }
        DeltaRead::Items(DeltaItems { ring: self, cursor: last_seen_seq })
    }
}

pub enum DeltaRead<'a, T> {
    Items(DeltaItems<'a, T>),
    Reset { current_seq: u64 },
}

pub struct DeltaItems<'a, T> {
    ring: &'a DeltaRing<T>,
    cursor: u64,
}

impl<'a, T> Iterator for DeltaItems<'a, T> {
    type Item = (u64, &'a T);

    fn next(&mut self) -> Option<Self::Item> {
        if self.cursor == self.ring.sequence {
            return None;
        }
        self.cursor += 1;
        let item = self.ring.slots[self.cursor as usize & self.ring.mask].as_ref().expect("retained delta");
        Some((self.cursor, item))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = (self.ring.sequence - self.cursor) as usize;
        (len, Some(len))
    }
}

impl<T> ExactSizeIterator for DeltaItems<'_, T> {}
impl<T> core::iter::FusedIterator for DeltaItems<'_, T> {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel::test_support::{OracleRng, STEPS};
    use std::collections::VecDeque;

    #[test]
    fn independent_consumers_match_bounded_history() {
        for capacity in [1, 8, 64] {
            let mut ring = DeltaRing::new(capacity);
            let mut oracle = VecDeque::new();
            let mut rng = OracleRng::new(51);
            let mut cursors = [0; 4];
            let mut seq = 0;
            for step in 0..STEPS {
                if !rng.next().is_multiple_of(4) {
                    seq += 1;
                    assert_eq!(ring.push(step), seq);
                    oracle.push_back((seq, step));
                    if oracle.len() > capacity {
                        oracle.pop_front();
                    }
                } else {
                    let cursor = &mut cursors[rng.index(4)];
                    match ring.read(*cursor) {
                        DeltaRead::Items(items) => {
                            assert!(seq - *cursor <= capacity as u64);
                            assert!(items.map(|(seq, item)| (seq, *item)).eq(oracle.iter().copied().filter(|entry| entry.0 > *cursor)));
                        }
                        DeltaRead::Reset { current_seq } => {
                            assert!(seq - *cursor > capacity as u64);
                            assert_eq!(current_seq, seq);
                        }
                    }
                    *cursor = seq;
                }
            }
            assert!(matches!(ring.read(seq + 1), DeltaRead::Reset { current_seq } if current_seq == seq));
        }
    }
}
