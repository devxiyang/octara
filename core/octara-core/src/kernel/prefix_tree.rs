//! A 32-way indexed sequence of nonnegative extents.

use alloc::vec::Vec;

#[path = "prefix_tree_edit.rs"]
mod edit;

const LANES: usize = 32;
const NONE: u32 = u32::MAX;

#[repr(C, align(128))]
struct PrefixNode([f32; LANES]);

const _: () = assert!(size_of::<PrefixNode>() == 128 && align_of::<PrefixNode>() == 128);

impl PrefixNode {
    fn rank(&self, y: f32) -> usize {
        #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
        {
            use core::arch::aarch64::*;
            // NEON is part of the selected target features.
            let query = unsafe { vdupq_n_f32(y) };
            let mut count = 0;
            for group in self.0.as_chunks::<16>().0 {
                // Each group contains four complete loads. Narrowing true masks
                // yields one 0xff byte per matching lane, or eight set bits.
                unsafe {
                    let p = group.as_ptr();
                    let mask0 = vcleq_f32(vld1q_f32(p), query);
                    let mask1 = vcleq_f32(vld1q_f32(p.add(4)), query);
                    let mask2 = vcleq_f32(vld1q_f32(p.add(8)), query);
                    let mask3 = vcleq_f32(vld1q_f32(p.add(12)), query);
                    let low = vcombine_u16(vmovn_u32(mask0), vmovn_u32(mask1));
                    let high = vcombine_u16(vmovn_u32(mask2), vmovn_u32(mask3));
                    let packed = vcombine_u8(vmovn_u16(low), vmovn_u16(high));
                    count += usize::from(vaddvq_u8(vcntq_u8(packed))) >> 3;
                }
            }
            count
        }
        #[cfg(not(all(target_arch = "aarch64", target_feature = "neon")))]
        self.0.partition_point(|&end| end <= y)
    }
}

enum Entries {
    Rows([f64; LANES]),
    Branch { children: [u32; LANES], ranks: [usize; LANES] },
}

struct Node {
    exact: [f64; LANES],
    entries: Entries,
    len: usize,
}

impl Node {
    fn with_entries(entries: Entries) -> Self {
        Self { exact: [0.0; LANES], entries, len: 0 }
    }

    fn count(&self) -> usize {
        match &self.entries {
            Entries::Rows(_) => self.len,
            Entries::Branch { ranks, .. } => ranks[self.len - 1],
        }
    }

    fn total(&self) -> f64 {
        before(&self.exact, self.len)
    }

    fn child_at(&self, rank: usize) -> (usize, usize, u32) {
        let Entries::Branch { children, ranks } = &self.entries else { unreachable!() };
        let lane = ranks[..self.len - 1].partition_point(|&end| end <= rank);
        (lane, rank - before(ranks, lane), children[lane])
    }

    fn rank_at(&self, node: &PrefixNode, base: f64, y: f64) -> usize {
        // The parent already proved that the last lane's end exceeds y.
        let last = self.len - 1;
        let mut lane = node.rank((y - base) as f32).min(last);
        // Rounding to f32 can merge otherwise distinct boundaries. Comparing
        // adjacent f64 ends also handles subtraction rounding at large offsets.
        if (lane > 0 && base + self.exact[lane - 1] > y) || (lane < last && base + self.exact[lane] <= y) {
            lane = self.exact[..last].partition_point(|&end| base + end <= y);
        }
        lane
    }
}

fn before<T: Copy + Default>(ends: &[T; LANES], lane: usize) -> T {
    lane.checked_sub(1).map_or_else(T::default, |i| ends[i])
}

/// A dynamic 32-way prefix tree. Extents must be finite and nonnegative.
/// Indexed edits and prefix searches take O(log n). Lookups and resizes
/// reuse the node arena and allocate no memory.
pub struct B32PrefixTree {
    // SIMD search lanes stay in a contiguous, cache-line-aligned column.
    // Keep structural state and precision corrections in the parallel column.
    lanes: Vec<PrefixNode>,
    nodes: Vec<Node>,
    free: Vec<u32>,
    root: u32,
}

impl Default for B32PrefixTree {
    fn default() -> Self {
        Self { lanes: Vec::new(), nodes: Vec::new(), free: Vec::new(), root: NONE }
    }
}

impl B32PrefixTree {
    /// The current number of extents.
    pub fn len(&self) -> usize {
        self.nodes.get(self.root as usize).map_or(0, Node::count)
    }

    pub fn is_empty(&self) -> bool {
        self.root == NONE
    }

    pub fn total(&self) -> f64 {
        self.nodes.get(self.root as usize).map_or(0.0, Node::total)
    }

    fn allocate(&mut self, node: Node) -> u32 {
        if let Some(id) = self.free.pop() {
            self.nodes[id as usize] = node;
            self.lanes[id as usize] = PrefixNode([f32::INFINITY; LANES]);
            id
        } else {
            let id = u32::try_from(self.nodes.len()).ok().filter(|&id| id != NONE).expect("prefix node slots exhausted");
            self.nodes.push(node);
            self.lanes.push(PrefixNode([f32::INFINITY; LANES]));
            id
        }
    }

    fn refresh<const RECOUNT: bool>(&mut self, id: u32, start: usize) {
        let id = id as usize;
        let mut end = before(&self.nodes[id].exact, start);
        let lanes = &mut self.lanes[id].0;
        let len = self.nodes[id].len;
        for (lane, approximate) in lanes.iter_mut().enumerate().take(len).skip(start) {
            let (height, child_count) = match &self.nodes[id].entries {
                Entries::Rows(rows) => (rows[lane], 0),
                Entries::Branch { children, .. } => {
                    let child = &self.nodes[children[lane] as usize];
                    (child.total(), if RECOUNT { child.count() } else { 0 })
                }
            };
            let node = &mut self.nodes[id];
            if RECOUNT && let Entries::Branch { ranks, .. } = &mut node.entries {
                ranks[lane] = before(ranks, lane) + child_count;
            }
            end += height;
            node.exact[lane] = end;
            *approximate = end as f32;
        }
        if RECOUNT {
            lanes[len..].fill(f32::INFINITY);
        }
    }

    pub fn get(&self, rank: usize) -> Option<f64> {
        if rank >= self.len() {
            return None;
        }
        let (leaf, lane) = self.leaf_at(rank);
        let Entries::Rows(rows) = &self.nodes[leaf as usize].entries else { unreachable!() };
        Some(rows[lane])
    }

    /// Replaces a row extent and returns its previous value.
    pub fn set(&mut self, rank: usize, extent: f64) -> Option<f64> {
        assert!(extent.is_finite() && extent >= 0.0, "prefix extent must be finite and nonnegative");
        if rank >= self.len() {
            return None;
        }
        Some(self.set_at(self.root, rank, extent))
    }

    fn set_at(&mut self, id: u32, rank: usize, extent: f64) -> f64 {
        let node = &mut self.nodes[id as usize];
        let (old, lane) = match &mut node.entries {
            Entries::Rows(rows) => (core::mem::replace(&mut rows[rank], extent), rank),
            Entries::Branch { .. } => {
                let (lane, inside, child) = node.child_at(rank);
                (self.set_at(child, inside, extent), lane)
            }
        };
        if old.to_bits() != extent.to_bits() {
            self.refresh::<false>(id, lane);
        }
        old
    }

    fn leaf_at(&self, mut rank: usize) -> (u32, usize) {
        let mut id = self.root;
        loop {
            let node = &self.nodes[id as usize];
            if matches!(node.entries, Entries::Rows(_)) {
                return (id, rank);
            }
            let (_, inside, child) = node.child_at(rank);
            (rank, id) = (inside, child);
        }
    }

    /// Sums the first `rank` extents, clamped to the length.
    pub fn prefix(&self, mut rank: usize) -> f64 {
        let mut id = self.root;
        let Some(root) = self.nodes.get(id as usize) else { return 0.0 };
        let mut base = 0.0;
        let mut limit = root.total();
        if rank >= root.count() {
            return limit;
        }
        while rank > 0 {
            let node = &self.nodes[id as usize];
            if matches!(node.entries, Entries::Rows(_)) {
                return (base + before(&node.exact, rank)).min(limit);
            }
            let (lane, inside, child) = node.child_at(rank);
            // A child inherits its parent's rounded interval. Clamping keeps
            // offsets monotone even if additions reassociate at a boundary.
            if lane < node.len - 1 {
                limit = limit.min(base + node.exact[lane]);
            }
            base = (base + before(&node.exact, lane)).min(limit);
            (id, rank) = (child, inside);
        }
        base
    }

    /// Returns the rank of the first row whose cumulative end exceeds `y`.
    /// Returns the length at or beyond the total, including for NaN.
    pub fn rank_at(&self, y: f64) -> usize {
        let mut id = self.root as usize;
        let Some(mut node) = self.nodes.get(id) else { return 0 };
        if y.is_nan() || y >= node.total() {
            return node.count();
        }
        let (mut rank, mut base) = (0, 0.0);
        loop {
            let lane = node.rank_at(&self.lanes[id], base, y);
            match &node.entries {
                Entries::Rows(_) => return rank + lane,
                Entries::Branch { children, ranks } => {
                    rank += before(ranks, lane);
                    base += before(&node.exact, lane);
                    id = children[lane] as usize;
                    node = &self.nodes[id];
                }
            }
        }
    }

    /// Replaces all extents in rank order with one bottom-up pass.
    pub fn rebuild(&mut self, extents: &[f64]) {
        assert_eq!(extents.len(), self.len(), "prefix rebuild must preserve length");
        assert!(extents.iter().all(|height| height.is_finite() && *height >= 0.0), "prefix extent must be finite and nonnegative");
        if !self.is_empty() {
            self.rebuild_node(self.root, extents);
        }
    }

    fn rebuild_node(&mut self, id: u32, extents: &[f64]) {
        let node = &mut self.nodes[id as usize];
        match &mut node.entries {
            Entries::Rows(rows) => rows[..node.len].copy_from_slice(extents),
            Entries::Branch { children, ranks } => {
                let (children, ranks, len) = (*children, *ranks, node.len);
                let mut start = 0;
                for (&child, &end) in children[..len].iter().zip(&ranks) {
                    self.rebuild_node(child, &extents[start..end]);
                    start = end;
                }
            }
        }
        self.refresh::<false>(id, 0);
    }
}

#[cfg(test)]
#[path = "prefix_tree_tests.rs"]
mod tests;
