//! Constant-time lowest common ancestor queries over an Euler tour.

use alloc::vec;
use alloc::vec::Vec;
use core::mem::{align_of, size_of};

const BLOCK: usize = 64;
const MICRO: usize = 8;
const PATTERNS: usize = 1 << (MICRO - 1);
const NONE: u32 = u32::MAX;

// Every Euler step changes the depth by ±1. Within eight visits, seven bits
// determine all range minima regardless of the absolute starting depth.
static MICRO_MINIMA: [[u8; MICRO * MICRO]; PATTERNS] = micro_minima();

const fn micro_minima() -> [[u8; MICRO * MICRO]; PATTERNS] {
    let mut table = [[0; MICRO * MICRO]; PATTERNS];
    let mut pattern = 0;
    while pattern < PATTERNS {
        let mut first = 0;
        while first < MICRO {
            let (mut depth, mut minimum_depth, mut minimum) = (0, 0, first);
            table[pattern][first * MICRO + first] = first as u8;
            let mut last = first + 1;
            while last < MICRO {
                depth += if pattern & (1 << (last - 1)) == 0 { -1 } else { 1 };
                if depth < minimum_depth {
                    minimum_depth = depth;
                    minimum = last;
                }
                table[pattern][first * MICRO + last] = minimum as u8;
                last += 1;
            }
            first += 1;
        }
        pattern += 1;
    }
    table
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Visit {
    node: u32,
    depth: u32,
}

#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct Block {
    shape: u64,
    // One byte per microblock endpoint, with a bit per candidate minimum to its left.
    candidates: u64,
}

const _: () = {
    assert!(size_of::<Visit>() == 8 && align_of::<Visit>() == 4);
    assert!(size_of::<Block>() == 16 && align_of::<Block>() == 8);
};

impl Block {
    fn new(visits: &[Visit]) -> Self {
        let mut block = Self { shape: 0, candidates: 0 };
        for (i, step) in visits.windows(2).enumerate() {
            block.shape |= u64::from(step[1].depth > step[0].depth) << i;
        }
        let mut depths = [0; BLOCK / MICRO];
        let mut mask = 0u8;
        for start in (0..visits.len()).step_by(MICRO) {
            let micro = start / MICRO;
            let end = (start + MICRO).min(visits.len()) - 1;
            let depth = visits[block.micro_min(start, end)].depth;
            depths[micro] = depth;
            // A shallower candidate to the right dominates a deeper one for
            // every range that includes both and ends at or after this microblock.
            while mask != 0 {
                let last = mask.ilog2() as usize;
                if depths[last] <= depth {
                    break;
                }
                mask &= !(1 << last);
            }
            mask |= 1 << micro;
            block.candidates |= u64::from(mask) << (micro * MICRO);
        }
        block
    }

    fn micro_min(self, first: usize, last: usize) -> usize {
        let start = first & !(MICRO - 1);
        let pattern = (self.shape >> start) as usize & (PATTERNS - 1);
        let offset = (first - start) * MICRO + (last - start);
        start + usize::from(MICRO_MINIMA[pattern][offset])
    }

    fn complete_micro_min(self, first: usize, last: usize) -> usize {
        let mask = (self.candidates >> (last * MICRO)) as u8 & (u8::MAX << first);
        let start = mask.trailing_zeros() as usize * MICRO;
        self.micro_min(start, start + MICRO - 1)
    }
}

/// Lowest common ancestor index for a snapshot of a dense, rooted forest.
///
/// Queries take constant time and allocate nothing. The Four Russians lookup
/// handles partial Euler blocks. Two overlapping power-of-two intervals give
/// the minimum over any complete blocks between the endpoints.
pub struct Lca {
    first: Vec<u32>,
    tour: Vec<Visit>,
    blocks: Vec<Block>,
    block_minima: Vec<Vec<u32>>,
}

impl Lca {
    /// Build an index from the parent of each node. `None` marks a root.
    ///
    /// Node IDs are indices in `parents` and may follow their children. Returns
    /// `None` for cycles, out-of-bounds parents, or an Euler tour too long to
    /// index with `u32`. Rebuild after changing the topology.
    pub fn from_parents(parents: &[Option<u32>]) -> Option<Self> {
        let root = u32::try_from(parents.len()).ok()?;
        let length = root.checked_mul(2)?.checked_add(1)? as usize;
        let mut children = vec![NONE; parents.len() + 1];
        let mut siblings = vec![NONE; parents.len()];
        for (node, &parent) in parents.iter().enumerate().rev() {
            if parent.is_some_and(|parent| parent >= root) {
                return None;
            }
            let parent = parent.unwrap_or(root) as usize;
            siblings[node] = core::mem::replace(&mut children[parent], node as u32);
        }

        let mut first = vec![NONE; parents.len()];
        let mut tour = Vec::with_capacity(length);
        let (mut node, mut depth) = (root, 0);
        tour.push(Visit { node, depth });
        loop {
            let child = children[node as usize];
            if child != NONE {
                children[node as usize] = siblings[child as usize];
                node = child;
                depth += 1;
                first[node as usize] = tour.len() as u32;
            } else if node == root {
                break;
            } else {
                node = parents[node as usize].unwrap_or(root);
                depth -= 1;
            }
            tour.push(Visit { node, depth });
        }
        // With one parent per node, a cycle cannot be reached from any root.
        if tour.len() != length {
            return None;
        }

        let blocks = tour.chunks(BLOCK).map(Block::new).collect();
        let mut index = Self { first, tour, blocks, block_minima: Vec::new() };
        index.build_block_minima();
        Some(index)
    }

    /// Return the lowest common ancestor, including either input node itself.
    /// Return `None` if the nodes belong to separate roots or are out of bounds.
    pub fn query(&self, a: u32, b: u32) -> Option<u32> {
        let &first = self.first.get(a as usize)?;
        let &last = self.first.get(b as usize)?;
        let minimum = self.range_min(first.min(last), first.max(last));
        let visit = self.tour[minimum as usize];
        (visit.depth != 0).then_some(visit.node)
    }

    fn range_min(&self, first: u32, last: u32) -> u32 {
        let from = first as usize / BLOCK;
        let to = last as usize / BLOCK;
        if from == to {
            return self.within_block(first, last);
        }
        let mut minimum = self.within_block(first, ((from + 1) * BLOCK - 1) as u32);
        let complete = to - from - 1;
        if complete != 0 {
            let level = complete.ilog2() as usize;
            let row = &self.block_minima[level];
            let middle = self.shallower(row[from + 1], row[to - (1 << level)]);
            minimum = self.shallower(minimum, middle);
        }
        self.shallower(minimum, self.within_block((to * BLOCK) as u32, last))
    }

    fn within_block(&self, first: u32, last: u32) -> u32 {
        let base = first as usize & !(BLOCK - 1);
        let block = self.blocks[base / BLOCK];
        let lo = first as usize - base;
        let hi = last as usize - base;
        let from = lo / MICRO;
        let to = hi / MICRO;
        let absolute = |offset| (base + offset) as u32;
        if from == to {
            return absolute(block.micro_min(lo, hi));
        }
        let mut minimum = absolute(block.micro_min(lo, (from + 1) * MICRO - 1));
        if to - from > 1 {
            let middle = absolute(block.complete_micro_min(from + 1, to - 1));
            minimum = self.shallower(minimum, middle);
        }
        self.shallower(minimum, absolute(block.micro_min(to * MICRO, hi)))
    }

    fn shallower(&self, left: u32, right: u32) -> u32 {
        if self.tour[left as usize].depth <= self.tour[right as usize].depth { left } else { right }
    }

    fn build_block_minima(&mut self) {
        let mut row = Vec::with_capacity(self.blocks.len());
        for start in (0..self.tour.len()).step_by(BLOCK) {
            let end = (start + BLOCK).min(self.tour.len()) - 1;
            row.push(self.within_block(start as u32, end as u32));
        }
        self.block_minima.push(row);
        let mut span = 2;
        while span <= self.blocks.len() {
            let previous = self.block_minima.last().unwrap();
            let row = (0..=self.blocks.len() - span).map(|start| self.shallower(previous[start], previous[start + span / 2])).collect();
            self.block_minima.push(row);
            span *= 2;
        }
    }
}

#[cfg(test)]
mod tests;
