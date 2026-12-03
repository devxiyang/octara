//! Flat subscriber rows and intrusive depth buckets for signal propagation.

use alloc::vec::Vec;

const DEPTHS: usize = 256;
const NONE: u32 = u32::MAX;

#[derive(Clone, Copy)]
#[repr(C)]
struct Signal {
    dirty_epoch: u32,
    previous: u32,
    next: u32,
    depth: u8,
    tier: u8,
    reserved: [u8; 2],
}

impl Signal {
    const fn new(depth: u8, tier: u8) -> Self {
        Self { dirty_epoch: 0, previous: NONE, next: NONE, depth, tier, reserved: [0; 2] }
    }
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Bucket {
    head: u32,
    tail: u32,
}

impl Bucket {
    const EMPTY: Self = Self { head: NONE, tail: NONE };
}

#[derive(Clone, Copy)]
struct Tier {
    buckets: [Bucket; DEPTHS],
    dirty_depths: [u64; 4],
    unordered_depths: [u64; 4],
}

impl Tier {
    const EMPTY: Self = Self { buckets: [Bucket::EMPTY; DEPTHS], dirty_depths: [0; 4], unordered_depths: [0; 4] };
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Row {
    start: u32,
    len: u32,
    capacity: u32,
}

const _: () = {
    assert!(size_of::<Signal>() == 16 && align_of::<Signal>() == 4);
    assert!(size_of::<Bucket>() == 8 && align_of::<Bucket>() == 4);
    assert!(size_of::<Row>() == 12 && align_of::<Row>() == 4);
};

/// A dense graph of signal slots with contiguous, compressed sparse subscriber
/// rows. Dirty slots occupy intrusive buckets ordered by depth then slot number
/// within each independently drained tier.
///
/// Scheduling, cancellation, and draining use storage created with each slot.
/// Slot creation and subscriber row edits can allocate.
pub struct TopoSignalSlab<const TIERS: usize = 1> {
    signals: Vec<Signal>,
    rows: Vec<Row>,
    edges: Vec<u32>,
    free_rows: [u32; u32::BITS as usize],
    tiers: [Tier; TIERS],
    epoch: u32,
}

impl<const TIERS: usize> Default for TopoSignalSlab<TIERS> {
    fn default() -> Self {
        Self {
            signals: Vec::new(),
            rows: Vec::new(),
            edges: Vec::new(),
            free_rows: [NONE; u32::BITS as usize],
            tiers: [Tier::EMPTY; TIERS],
            epoch: 1,
        }
    }
}

impl TopoSignalSlab {
    /// Creates slots in input order, with empty subscriber rows.
    pub fn new(depths: &[u8]) -> Self {
        assert!(u32::try_from(depths.len()).is_ok(), "signal slab exhausted");
        Self {
            signals: depths.iter().copied().map(|depth| Signal::new(depth, 0)).collect(),
            rows: alloc::vec![Row::default(); depths.len()],
            ..Self::default()
        }
    }

    /// Appends a slot with no subscribers and returns its index.
    pub fn push_node(&mut self, depth: u8) -> u32 {
        self.push_node_in(depth, 0)
    }

    /// Removes the next dirty slot, smallest depth and then slot number first.
    pub fn pop_dirty(&mut self) -> Option<u32> {
        self.pop_dirty_in(0)
    }

    /// Evaluates pending slots in topological order. A changed output (the
    /// callback returns true) schedules its subscribers. Each slot is evaluated
    /// at most once in this drain, in O(dirty slots + visited edges) time.
    pub fn drain(&mut self, mut evaluate: impl FnMut(u32) -> bool) {
        while let Some(node) = self.pop_dirty() {
            if evaluate(node) {
                let row = self.rows[node as usize];
                let depth = self.depth(node);
                for index in row.start..row.start + row.len {
                    let subscriber = self.edges[index as usize];
                    assert!(self.depth(subscriber) > depth, "signal edges must point to slots at greater depths");
                    self.mark_dirty(subscriber);
                }
            }
        }
    }
}

impl<const TIERS: usize> TopoSignalSlab<TIERS> {
    /// Appends a slot with no subscribers in the given evaluation tier.
    pub fn push_node_in(&mut self, depth: u8, tier: u8) -> u32 {
        assert!(usize::from(tier) < TIERS, "signal tier out of bounds");
        let node = u32::try_from(self.signals.len()).expect("signal slab exhausted");
        assert_ne!(node, NONE, "signal slab exhausted");
        self.signals.push(Signal::new(depth, tier));
        self.rows.push(Row::default());
        node
    }

    /// Resets a retired slot and assigns its replacement a depth and tier.
    /// Remove any incoming edges before reusing the slot.
    pub fn reset_node(&mut self, node: u32, depth: u8, tier: u8) {
        assert!(usize::from(tier) < TIERS, "signal tier out of bounds");
        self.cancel_dirty(node);
        self.resize_row(node, 0);
        self.signals[node as usize] = Signal::new(depth, tier);
    }

    /// Returns the stored depth of a slot.
    pub fn depth(&self, node: u32) -> u8 {
        self.signals[node as usize].depth
    }

    /// Changes a slot's depth, moving it to the new bucket if pending.
    ///
    /// After editing topology, restore strictly rising depths along every edge
    /// before calling `drain`.
    pub fn set_depth(&mut self, node: u32, depth: u8) {
        if self.depth(node) == depth {
            return;
        }
        let pending = self.cancel_dirty(node);
        self.signals[node as usize].depth = depth;
        if pending {
            self.mark_dirty(node);
        }
    }

    /// Returns the flat subscriber row of a slot.
    pub fn subscribers(&self, node: u32) -> &[u32] {
        let row = self.rows[node as usize];
        &self.edges[row.start as usize..row.start as usize + row.len as usize]
    }

    /// Replaces a slot's outgoing edge row, preserving the supplied order.
    ///
    /// Each subscriber must be a valid slot at a greater depth. A flat edge
    /// slab reserves spare row capacity so local edits never shift other rows.
    pub fn replace_subscribers(&mut self, node: u32, subscribers: &[u32]) {
        let depth = self.signals[node as usize].depth;
        assert!(
            subscribers.iter().all(|&id| self.signals.get(id as usize).is_some_and(|signal| signal.depth > depth)),
            "signal edges must point to valid slots at greater depths"
        );
        let row = self.resize_row(node, u32::try_from(subscribers.len()).expect("subscriber row exhausted"));
        self.edges[row.start as usize..row.start as usize + subscribers.len()].copy_from_slice(subscribers);
    }

    /// Appends an edge while editing topology. Restore strictly rising depths
    /// before using automatic propagation through `drain`.
    pub fn add_subscriber(&mut self, node: u32, subscriber: u32) {
        assert!(node != subscriber && (subscriber as usize) < self.signals.len(), "invalid subscriber slot");
        let len = self.rows[node as usize].len.checked_add(1).expect("subscriber row exhausted");
        let row = self.resize_row(node, len);
        self.edges[(row.start + len - 1) as usize] = subscriber;
    }

    /// Removes the first matching edge, preserving the other edges' order.
    pub fn remove_subscriber(&mut self, node: u32, subscriber: u32) -> bool {
        let Some(position) = self.subscribers(node).iter().position(|&id| id == subscriber) else { return false };
        let row = self.rows[node as usize];
        let removed = row.start as usize + position;
        self.edges.copy_within(removed + 1..(row.start + row.len) as usize, removed);
        self.resize_row(node, row.len - 1);
        true
    }

    /// Removes and returns the last edge in a row.
    pub fn pop_subscriber(&mut self, node: u32) -> Option<u32> {
        let subscriber = *self.subscribers(node).last()?;
        self.resize_row(node, self.rows[node as usize].len - 1);
        Some(subscriber)
    }

    fn resize_row(&mut self, node: u32, len: u32) -> Row {
        let old = self.rows[node as usize];
        let row = if len == 0 {
            self.release_row(old);
            Row::default()
        } else if len <= old.capacity && len > old.capacity / 4 {
            Row { len, ..old }
        } else {
            let capacity = len.checked_next_power_of_two().expect("subscriber row exhausted");
            let start = self.allocate_row(capacity);
            let retained = old.len.min(len);
            self.edges.copy_within(old.start as usize..(old.start + retained) as usize, start as usize);
            self.release_row(old);
            Row { start, len, capacity }
        };
        self.rows[node as usize] = row;
        row
    }

    fn allocate_row(&mut self, capacity: u32) -> u32 {
        let free = &mut self.free_rows[capacity.trailing_zeros() as usize];
        if *free != NONE {
            let start = *free;
            *free = self.edges[start as usize];
            start
        } else {
            let start = u32::try_from(self.edges.len()).expect("signal edge slab exhausted");
            let end = start.checked_add(capacity).expect("signal edge slab exhausted");
            self.edges.resize(end as usize, 0);
            start
        }
    }

    fn release_row(&mut self, row: Row) {
        if row.capacity != 0 {
            let free = &mut self.free_rows[row.capacity.trailing_zeros() as usize];
            self.edges[row.start as usize] = *free;
            *free = row.start;
        }
    }

    /// Schedules a slot once while it is pending. Returns whether it was added.
    pub fn mark_dirty(&mut self, node: u32) -> bool {
        let signal = &mut self.signals[node as usize];
        if signal.dirty_epoch == self.epoch {
            return false;
        }
        let depth = usize::from(signal.depth);
        let tier = &mut self.tiers[usize::from(signal.tier)];
        let bucket = &mut tier.buckets[depth];
        signal.dirty_epoch = self.epoch;
        signal.previous = bucket.tail;
        signal.next = NONE;
        if bucket.tail == NONE {
            bucket.head = node;
        } else {
            if bucket.tail > node {
                tier.unordered_depths[depth / 64] |= 1 << (depth % 64);
            }
            self.signals[bucket.tail as usize].next = node;
        }
        bucket.tail = node;
        tier.dirty_depths[depth / 64] |= 1 << (depth % 64);
        true
    }

    /// Cancels a slot's pending evaluation. Returns whether it was removed.
    pub fn cancel_dirty(&mut self, node: u32) -> bool {
        let Signal { dirty_epoch, previous, next, depth, tier, .. } = self.signals[node as usize];
        if dirty_epoch != self.epoch {
            return false;
        }
        let depth = usize::from(depth);
        let tier = &mut self.tiers[usize::from(tier)];
        let bucket = &mut tier.buckets[depth];
        if previous == NONE {
            bucket.head = next;
        } else {
            self.signals[previous as usize].next = next;
        }
        if next == NONE {
            bucket.tail = previous;
        } else {
            self.signals[next as usize].previous = previous;
        }
        if bucket.head == NONE {
            tier.dirty_depths[depth / 64] &= !(1 << (depth % 64));
        }
        if bucket.head == bucket.tail {
            tier.unordered_depths[depth / 64] &= !(1 << (depth % 64));
        }
        self.signals[node as usize].dirty_epoch = 0;
        true
    }

    /// Returns whether there are no pending evaluations.
    pub fn is_idle(&self) -> bool {
        self.tiers.iter().all(|tier| tier.dirty_depths == [0; 4])
    }

    /// Discards pending evaluations without visiting individual slots.
    /// On epoch overflow, clears the tags before reusing epoch one.
    pub fn clear_dirty(&mut self) {
        self.tiers = [Tier::EMPTY; TIERS];
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            for signal in &mut self.signals {
                signal.dirty_epoch = 0;
            }
            self.epoch = 1;
        }
    }

    /// Removes the next dirty slot in one tier by ascending depth and slot number.
    pub fn pop_dirty_in(&mut self, tier: u8) -> Option<u32> {
        let tier = &mut self.tiers[usize::from(tier)];
        let (word, bits) = tier.dirty_depths.iter().copied().enumerate().find(|&(_, bits)| bits != 0)?;
        let bit = 1 << bits.trailing_zeros();
        let depth = word * 64 + bits.trailing_zeros() as usize;
        let bucket = &mut tier.buckets[depth];
        if tier.unordered_depths[word] & bit != 0 {
            sort_bucket(&mut self.signals, bucket);
            tier.unordered_depths[word] &= !bit;
        }
        let node = bucket.head;
        self.cancel_dirty(node);
        Some(node)
    }
}

// Stable radix passes over intrusive links. A bucket usually arrives in slot
// order. Sorting the exceptions needs stack storage and at most eight passes.
fn sort_bucket(signals: &mut [Signal], bucket: &mut Bucket) {
    let slot_bits = u32::BITS - ((signals.len() - 1) as u32).leading_zeros();
    for shift in (0..slot_bits).step_by(4) {
        let mut bins = [Bucket::EMPTY; 16];
        let mut node = bucket.head;
        while node != NONE {
            let next = signals[node as usize].next;
            let bin = &mut bins[((node >> shift) & 15) as usize];
            if bin.head == NONE {
                bin.head = node;
            } else {
                signals[bin.tail as usize].next = node;
            }
            bin.tail = node;
            node = next;
        }
        *bucket = Bucket::EMPTY;
        for bin in bins.into_iter().filter(|bin| bin.head != NONE) {
            if bucket.head == NONE {
                bucket.head = bin.head;
            } else {
                signals[bucket.tail as usize].next = bin.head;
            }
            bucket.tail = bin.tail;
        }
        signals[bucket.tail as usize].next = NONE;
    }
    let mut node = bucket.head;
    let mut previous = NONE;
    while node != NONE {
        let signal = &mut signals[node as usize];
        signal.previous = previous;
        previous = node;
        node = signal.next;
    }
}

#[cfg(test)]
mod tests;
