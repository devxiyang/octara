use alloc::vec::Vec;

const SHIFT: u32 = 8;
const WIDTH: usize = 1 << SHIFT;
const MASK: usize = WIDTH - 1;
const NONE: usize = usize::MAX;

/// A stable registration. A stale ID cannot cancel a reused slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TimerId {
    index: usize,
    sequence: u64,
}

/// Rounds a deadline up to an 8 ms boundary when the caller permits that delay.
pub fn coalesced_deadline_ms(deadline_ms: u64, slack_ms: u64) -> u64 {
    let delay = deadline_ms.wrapping_neg() & 7;
    if delay <= slack_ms { deadline_ms.saturating_add(delay) } else { deadline_ms }
}

/// Millisecond timing wheel with two 256-bucket levels and indexed heap overflow.
///
/// Short timers are inserted and cancelled in constant time. Ticking skips empty
/// buckets, and each upper-level timer moves down at most once. Equal deadlines
/// are delivered in registration order.
pub struct TimingWheel<T> {
    now: u64,
    sequence: u64,
    low: Buckets,
    high: Buckets,
    slots: Vec<Slot<T>>,
    free: usize,
    overflow: Vec<usize>,
}

#[derive(Clone, Copy)]
struct List {
    head: usize,
    tail: usize,
}

struct Buckets {
    lists: [List; WIDTH],
    occupied: [u64; WIDTH / 64],
}

impl Buckets {
    const fn new() -> Self {
        Self { lists: [List { head: NONE, tail: NONE }; WIDTH], occupied: [0; WIDTH / 64] }
    }

    fn mark(&mut self, bucket: usize, occupied: bool) {
        let bit = 1u64 << (bucket % 64);
        let word = &mut self.occupied[bucket / 64];
        if occupied {
            *word |= bit;
        } else {
            *word &= !bit;
        }
    }

    fn first_from(&self, start: usize) -> Option<usize> {
        for (index, &word) in self.occupied.iter().enumerate().skip(start / 64) {
            let mask = if index == start / 64 { u64::MAX << (start % 64) } else { u64::MAX };
            let bits = word & mask;
            if bits != 0 {
                return Some(index * 64 + bits.trailing_zeros() as usize);
            }
        }
        None
    }
}

#[derive(Clone, Copy)]
enum Place {
    Low(usize),
    High(usize),
    Overflow(usize),
}

struct Slot<T> {
    value: Option<T>,
    deadline: u64,
    sequence: u64,
    place: Place,
    prev: usize,
    next: usize,
}

impl<T> Default for TimingWheel<T> {
    fn default() -> Self {
        Self::with_capacity(0, 0, 0)
    }
}

impl<T> TimingWheel<T> {
    pub fn with_capacity(now_ms: u64, timers: usize, overflow: usize) -> Self {
        Self {
            now: now_ms,
            sequence: 0,
            low: Buckets::new(),
            high: Buckets::new(),
            slots: Vec::with_capacity(timers),
            free: NONE,
            overflow: Vec::with_capacity(overflow),
        }
    }

    /// Registers a deadline. A past deadline is due at the current tick.
    #[track_caller]
    pub fn insert(&mut self, deadline_ms: u64, slack_ms: u64, value: T) -> TimerId {
        let deadline = coalesced_deadline_ms(deadline_ms.max(self.now), slack_ms);
        self.sequence = self.sequence.checked_add(1).expect("timer sequence exhausted");
        let slot = Slot { value: Some(value), deadline, sequence: self.sequence, place: Place::Low(0), prev: NONE, next: NONE };
        let index = if self.free == NONE {
            self.slots.push(slot);
            self.slots.len() - 1
        } else {
            let index = self.free;
            self.free = self.slots[index].next;
            self.slots[index] = slot;
            index
        };
        let pages = (deadline >> SHIFT) - (self.now >> SHIFT);
        match pages {
            0 => self.link(index, Place::Low(deadline as usize & MASK)),
            1..=255 => self.link(index, Place::High((deadline >> SHIFT) as usize & MASK)),
            _ => {
                let position = self.overflow.len();
                self.slots[index].place = Place::Overflow(position);
                self.overflow.push(index);
                self.sift_up(position);
            }
        }
        TimerId { index, sequence: self.sequence }
    }

    pub fn get_mut(&mut self, id: TimerId) -> Option<&mut T> {
        let slot = self.slots.get_mut(id.index)?;
        (slot.sequence == id.sequence).then_some(())?;
        slot.value.as_mut()
    }

    pub fn cancel(&mut self, id: TimerId) -> Option<T> {
        self.get_mut(id)?;
        self.remove(id.index)
    }

    /// The exact earliest scheduled wake, including overflow.
    pub fn next_deadline(&self) -> Option<u64> {
        let near = self.low_index().map(|index| self.slots[index].deadline).or_else(|| {
            let bucket = self.high_bucket()?;
            let mut index = self.high.lists[bucket].head;
            let mut earliest = u64::MAX;
            while index != NONE {
                earliest = earliest.min(self.slots[index].deadline);
                index = self.slots[index].next;
            }
            Some(earliest)
        });
        near.into_iter().chain(self.overflow.first().map(|&index| self.slots[index].deadline)).min()
    }

    /// Pops the next due timer. Call until empty to finish advancing to `now_ms`.
    #[track_caller]
    pub fn pop_due(&mut self, now_ms: u64) -> Option<(TimerId, T)> {
        assert!(now_ms >= self.now, "timing wheel cannot go backwards");
        let overflow = self.overflow.first().copied().filter(|&index| self.slots[index].deadline <= now_ms);
        if self.low_index().is_none()
            && let Some(bucket) = self.high_bucket()
        {
            let head = self.high.lists[bucket].head;
            let start = self.slots[head].deadline & !(MASK as u64);
            let limit = overflow.map_or(now_ms, |index| self.slots[index].deadline);
            if start <= limit {
                self.now = start;
                while self.high.lists[bucket].head != NONE {
                    let index = self.high.lists[bucket].head;
                    self.unlink(index, Place::High(bucket));
                    self.link(index, Place::Low(self.slots[index].deadline as usize & MASK));
                }
            }
        }
        let next = self
            .low_index()
            .filter(|&index| self.slots[index].deadline <= now_ms)
            .into_iter()
            .chain(overflow)
            .min_by_key(|&index| self.key(index));
        let Some(index) = next else {
            self.now = now_ms;
            return None;
        };
        let slot = &self.slots[index];
        self.now = slot.deadline;
        let id = TimerId { index, sequence: slot.sequence };
        self.remove(index).map(|value| (id, value))
    }

    fn low_index(&self) -> Option<usize> {
        self.low.first_from(self.now as usize & MASK).map(|bucket| self.low.lists[bucket].head)
    }

    fn high_bucket(&self) -> Option<usize> {
        let start = ((self.now >> SHIFT) as usize & MASK).wrapping_add(1) & MASK;
        self.high.first_from(start).or_else(|| self.high.first_from(0))
    }

    fn key(&self, index: usize) -> (u64, u64) {
        let slot = &self.slots[index];
        (slot.deadline, slot.sequence)
    }

    fn buckets(&mut self, place: Place) -> (&mut Buckets, usize, &mut [Slot<T>]) {
        match place {
            Place::Low(bucket) => (&mut self.low, bucket, &mut self.slots),
            Place::High(bucket) => (&mut self.high, bucket, &mut self.slots),
            Place::Overflow(_) => unreachable!("heap entry has no bucket"),
        }
    }

    fn link(&mut self, index: usize, place: Place) {
        let (buckets, bucket, slots) = self.buckets(place);
        let list = &mut buckets.lists[bucket];
        let tail = list.tail;
        slots[index].place = place;
        slots[index].prev = tail;
        slots[index].next = NONE;
        if tail == NONE {
            list.head = index;
        } else {
            slots[tail].next = index;
        }
        list.tail = index;
        buckets.mark(bucket, true);
    }

    fn unlink(&mut self, index: usize, place: Place) {
        let (buckets, bucket, slots) = self.buckets(place);
        let (prev, next) = (slots[index].prev, slots[index].next);
        let list = &mut buckets.lists[bucket];
        if prev == NONE {
            list.head = next;
        } else {
            slots[prev].next = next;
        }
        if next == NONE {
            list.tail = prev;
        } else {
            slots[next].prev = prev;
        }
        let occupied = list.head != NONE;
        buckets.mark(bucket, occupied);
    }

    fn remove(&mut self, index: usize) -> Option<T> {
        match self.slots[index].place {
            Place::Overflow(position) => self.heap_remove(position),
            place => self.unlink(index, place),
        }
        let slot = &mut self.slots[index];
        slot.next = self.free;
        self.free = index;
        slot.value.take()
    }

    fn heap_remove(&mut self, position: usize) {
        self.overflow.swap_remove(position);
        if let Some(&moved) = self.overflow.get(position) {
            self.slots[moved].place = Place::Overflow(position);
            if self.sift_up(position) == position {
                self.sift_down(position);
            }
        }
    }

    fn heap_swap(&mut self, left: usize, right: usize) {
        self.overflow.swap(left, right);
        self.slots[self.overflow[left]].place = Place::Overflow(left);
        self.slots[self.overflow[right]].place = Place::Overflow(right);
    }

    fn sift_up(&mut self, mut position: usize) -> usize {
        while position > 0 {
            let parent = (position - 1) / 2;
            if self.key(self.overflow[parent]) <= self.key(self.overflow[position]) {
                break;
            }
            self.heap_swap(parent, position);
            position = parent;
        }
        position
    }

    fn sift_down(&mut self, mut position: usize) {
        loop {
            let left = 2 * position + 1;
            let right = left + 1;
            if left >= self.overflow.len() {
                break;
            }
            let child =
                if right < self.overflow.len() && self.key(self.overflow[right]) < self.key(self.overflow[left]) { right } else { left };
            if self.key(self.overflow[position]) <= self.key(self.overflow[child]) {
                break;
            }
            self.heap_swap(position, child);
            position = child;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel::test_support::{OracleRng, STEPS};
    use std::collections::BTreeMap;

    #[test]
    fn deadlines_and_cancellation_match_ordered_oracle() {
        let mut wheel = TimingWheel::default();
        let mut oracle = BTreeMap::new();
        let mut ids = [None; 256];
        let mut rng = OracleRng::new(97);
        let mut now = 0;
        for step in 0..STEPS {
            let cell = rng.index(ids.len());
            match rng.index(5) {
                0..=2 if ids[cell].is_none() => {
                    let delay = [3, 255, 60_000, 150_000][rng.index(4)];
                    let ideal = now + rng.next() % delay;
                    let slack = rng.next() % 16;
                    let boundary = ideal.div_ceil(8) * 8;
                    let deadline = if boundary - ideal <= slack { boundary } else { ideal };
                    let key = (deadline, step);
                    let id = wheel.insert(ideal, slack, cell);
                    ids[cell] = Some((key, id));
                    oracle.insert(key, (id, cell));
                }
                3 => {
                    if let Some((key, id)) = ids[cell].take() {
                        assert_eq!(wheel.cancel(id), Some(cell));
                        assert_eq!(wheel.cancel(id), None);
                        oracle.remove(&key);
                    }
                }
                _ => {
                    now += rng.next() % 1024;
                    while oracle.first_key_value().is_some_and(|(&key, _)| key.0 <= now) {
                        let (_, (id, cell)) = oracle.pop_first().unwrap();
                        assert_eq!(wheel.pop_due(now), Some((id, cell)));
                        ids[cell] = None;
                    }
                    assert_eq!(wheel.pop_due(now), None);
                }
            }
            assert_eq!(wheel.next_deadline(), oracle.first_key_value().map(|(key, _)| key.0));
        }
    }

    #[test]
    fn jumps_skip_empty_ticks_and_preserve_ties_with_overflow() {
        let mut wheel = TimingWheel::default();
        let long = wheel.insert(u64::MAX, 8, "long");
        assert_eq!(wheel.pop_due(u64::MAX - 100), None);
        let short = wheel.insert(u64::MAX, 8, "short");
        assert_eq!(wheel.pop_due(u64::MAX), Some((long, "long")));
        assert_eq!(wheel.pop_due(u64::MAX), Some((short, "short")));
        assert_eq!(wheel.pop_due(u64::MAX), None);
    }
}
