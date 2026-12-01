//! Unrolled blocks for a depth-first preorder forest.

use alloc::vec::Vec;
use core::mem::{align_of, size_of};
use core::ops::Range;

const BLOCK: usize = 128;
const MIN: usize = BLOCK / 2;
const MAX: usize = BLOCK * 2;

#[derive(Clone, Copy)]
#[repr(C)]
struct Span {
    depth: u32,
    subtree_len: u32,
}

const _: () = assert!(size_of::<Span>() == 8 && align_of::<Span>() == 4);
const _: () = assert!(BLOCK.is_power_of_two());

struct Block<T> {
    start: usize,
    spans: Vec<Span>,
    values: Vec<T>,
}

impl<T> Block<T> {
    fn new() -> Self {
        Self { start: 0, spans: Vec::with_capacity(MAX), values: Vec::with_capacity(MAX) }
    }

    fn end(&self) -> usize {
        self.start + self.values.len()
    }

    fn remove(&mut self, range: Range<usize>) {
        self.spans.drain(range.clone());
        self.values.drain(range);
    }
}

/// A preorder forest stored in blocks of 64 to 256 nodes.
///
/// A single block can be smaller. The rank directory gives constant-time
/// lookups and subtree skips. Edits move payloads within the affected blocks
/// and refresh the directory from the changed block onward.
pub struct BlockFlatTree<T: Copy> {
    blocks: Vec<Block<T>>,
    spare: Vec<Block<T>>,
    // One directory entry per MIN ranks. At most one block boundary can
    // occur between an entry's sampled rank and any rank it covers.
    directory: Vec<u32>,
    len: usize,
}

impl<T: Copy> Default for BlockFlatTree<T> {
    fn default() -> Self {
        Self { blocks: Vec::new(), spare: Vec::new(), directory: Vec::new(), len: 0 }
    }
}

impl<T: Copy> BlockFlatTree<T> {
    /// Builds a forest from preorder (depth, value) pairs. Root depth is zero.
    ///
    /// Returns `None` for a depth jump or more than `u32::MAX` nodes.
    pub fn from_preorder(nodes: impl IntoIterator<Item = (u32, T)>) -> Option<Self> {
        let mut tree = Self::default();
        let mut open = Vec::new();
        for (depth, value) in nodes {
            if depth as usize > open.len() || tree.len == u32::MAX as usize {
                return None;
            }
            tree.close_spans(&mut open, depth as usize);
            if tree.blocks.last().is_none_or(|block| block.values.len() == BLOCK) {
                let mut block = Block::new();
                block.start = tree.len;
                tree.blocks.push(block);
            }
            let block = tree.blocks.last_mut().expect("current block");
            open.push(tree.len);
            block.spans.push(Span { depth, subtree_len: 1 });
            block.values.push(value);
            tree.len += 1;
        }
        tree.close_spans(&mut open, 0);
        if !tree.is_empty() {
            tree.rebalance(tree.blocks.len() - 1);
            tree.reindex(0);
        }
        Some(tree)
    }

    fn close_spans(&mut self, open: &mut Vec<usize>, depth: usize) {
        while open.len() > depth {
            let rank = open.pop().expect("open subtree");
            self.blocks[rank / BLOCK].spans[rank % BLOCK].subtree_len = (self.len - rank) as u32;
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn locate(&self, rank: usize) -> (usize, usize) {
        let block = self.directory[rank / MIN] as usize;
        let block = block + usize::from(rank >= self.blocks[block].end());
        (block, rank - self.blocks[block].start)
    }

    fn span(&self, rank: usize) -> Option<Span> {
        if rank >= self.len {
            return None;
        }
        let (block, offset) = self.locate(rank);
        Some(self.blocks[block].spans[offset])
    }

    pub fn get(&self, rank: usize) -> Option<&T> {
        if rank >= self.len {
            return None;
        }
        let (block, offset) = self.locate(rank);
        Some(&self.blocks[block].values[offset])
    }

    /// Returns a node's depth, value, and exclusive subtree end.
    pub fn entry(&self, rank: usize) -> Option<(u32, &T, usize)> {
        if rank >= self.len {
            return None;
        }
        let (block, offset) = self.locate(rank);
        let block = &self.blocks[block];
        let span = block.spans[offset];
        Some((span.depth, &block.values[offset], rank + span.subtree_len as usize))
    }

    /// Returns the node and all its descendants as a half-open rank range.
    pub fn subtree_range(&self, rank: usize) -> Option<Range<usize>> {
        let span = self.span(rank)?;
        Some(rank..rank + span.subtree_len as usize)
    }

    /// Yields contiguous blocks in preorder without inspecting individual ranks.
    pub fn chunks(&self) -> impl Iterator<Item = &[T]> {
        self.blocks.iter().map(|block| block.values.as_slice())
    }

    /// Visits a rank interval in preorder, returning each depth and value.
    ///
    /// Panics for a reversed or out-of-bounds interval.
    pub fn preorder(&self, range: Range<usize>) -> impl Iterator<Item = (u32, &T)> {
        assert!(range.start <= range.end && range.end <= self.len, "preorder rank interval");
        let blocks = if range.is_empty() {
            &self.blocks[..0]
        } else {
            let (first, _) = self.locate(range.start);
            let (last, _) = self.locate(range.end - 1);
            &self.blocks[first..=last]
        };
        blocks.iter().flat_map(move |block| {
            let start = range.start.saturating_sub(block.start);
            let end = range.end.min(block.end()) - block.start;
            block.spans[start..end].iter().zip(&block.values[start..end]).map(|(span, value)| (span.depth, value))
        })
    }

    /// Borrows payloads by rank while keeping subtree lengths immutable.
    pub fn values_mut(&mut self) -> BlockRangeMut<'_, T> {
        BlockRangeMut::new(&mut [], &mut self.blocks, &mut [])
    }

    /// Inserts a leaf before the child at `rank` or appends to its parent's children.
    ///
    /// Give the parent's ranks from the root through the parent itself, or
    /// an empty path to insert a root. An invalid path or boundary is rejected.
    pub fn insert_leaf(&mut self, rank: usize, ancestors: &[usize], value: T) -> bool {
        if self.len == u32::MAX as usize || !self.child_boundary(rank, ancestors) {
            return false;
        }
        for &ancestor in ancestors {
            let (block, offset) = self.locate(ancestor);
            self.blocks[block].spans[offset].subtree_len += 1;
        }
        if self.blocks.is_empty() {
            let block = self.take_block();
            self.blocks.push(block);
        }
        let (mut block, mut offset) = if rank == self.len {
            let block = self.blocks.len() - 1;
            (block, self.blocks[block].values.len())
        } else {
            self.locate(rank)
        };
        let changed_block = block;
        if self.blocks[block].values.len() == MAX {
            let mut sibling = self.take_block();
            let full = &mut self.blocks[block];
            sibling.spans.extend(full.spans.drain(BLOCK..));
            sibling.values.extend(full.values.drain(BLOCK..));
            self.blocks.insert(block + 1, sibling);
            if offset >= BLOCK {
                block += 1;
                offset -= BLOCK;
            }
        }
        let block = &mut self.blocks[block];
        block.spans.insert(offset, Span { depth: ancestors.len() as u32, subtree_len: 1 });
        block.values.insert(offset, value);
        self.len += 1;
        self.reindex(changed_block);
        true
    }

    /// Removes a subtree and returns the number of nodes removed.
    ///
    /// The ancestor path uses the same convention as for
    /// [`insert_leaf`](Self::insert_leaf). Ranks are those before the edit.
    pub fn remove_subtree(&mut self, rank: usize, ancestors: &[usize]) -> Option<usize> {
        let span = self.span(rank)?;
        if span.depth as usize != ancestors.len() || !self.child_boundary(rank, ancestors) {
            return None;
        }
        let removed = span.subtree_len as usize;
        let end = rank + removed;
        for &ancestor in ancestors {
            let (block, offset) = self.locate(ancestor);
            self.blocks[block].spans[offset].subtree_len -= removed as u32;
        }
        let (first, start) = self.locate(rank);
        let (last, final_offset) = self.locate(end - 1);
        if first == last {
            self.blocks[first].remove(start..final_offset + 1);
        } else {
            let first_len = self.blocks[first].values.len();
            self.blocks[first].remove(start..first_len);
            self.blocks[last].remove(0..final_offset + 1);
            self.spare.extend(self.blocks.drain(first + 1..last));
        }
        self.len -= removed;
        let changed_block = self.rebalance(first);
        if last != first {
            self.rebalance(first + 1);
        }
        if self.len == 0 {
            self.spare.extend(self.blocks.pop());
        }
        self.reindex(changed_block);
        Some(removed)
    }

    fn child_boundary(&self, rank: usize, ancestors: &[usize]) -> bool {
        let (mut first, mut end) = (0, self.len);
        for (depth, &rank) in ancestors.iter().enumerate() {
            if !(first..end).contains(&rank) {
                return false;
            }
            let span = self.span(rank).expect("ancestor rank");
            if span.depth as usize != depth {
                return false;
            }
            first = rank + 1;
            end = rank + span.subtree_len as usize;
        }
        (first..=end).contains(&rank) && (rank == end || self.span(rank).is_some_and(|span| span.depth as usize == ancestors.len()))
    }

    fn take_block(&mut self) -> Block<T> {
        let mut block = self.spare.pop().unwrap_or_else(Block::new);
        block.spans.clear();
        block.values.clear();
        block
    }

    fn rebalance(&mut self, mut block: usize) -> usize {
        let mut first_changed = block;
        while self.blocks.len() > 1 && self.blocks.get(block).is_some_and(|entry| entry.values.len() < MIN) {
            let right = (block + 1).min(self.blocks.len() - 1);
            let left = right - 1;
            first_changed = first_changed.min(left);
            let (before, after) = self.blocks.split_at_mut(right);
            let (a, b) = (&mut before[left], &mut after[0]);
            let total = a.values.len() + b.values.len();
            let left_len = if total <= MAX { total } else { total / 2 };
            move_boundary(&mut a.spans, &mut b.spans, left_len);
            move_boundary(&mut a.values, &mut b.values, left_len);
            if total <= MAX {
                self.spare.push(self.blocks.remove(right));
            }
            block = left;
        }
        first_changed
    }

    fn reindex(&mut self, first: usize) {
        let mut start = first.checked_sub(1).map_or(0, |previous| self.blocks[previous].end());
        self.directory.truncate(start.div_ceil(MIN));
        for (index, block) in self.blocks.iter_mut().enumerate().skip(first) {
            block.start = start;
            start = block.end();
            self.directory.resize(start.div_ceil(MIN), index as u32);
        }
    }
}

fn move_boundary<T>(left: &mut Vec<T>, right: &mut Vec<T>, new_left_len: usize) {
    let old_left_len = left.len();
    if new_left_len < old_left_len {
        right.extend(left.drain(new_left_len..));
        right.rotate_right(old_left_len - new_left_len);
    } else {
        left.extend(right.drain(..new_left_len - old_left_len));
    }
}

/// An exclusive view of a range, possibly spanning several preorder blocks.
pub struct BlockRangeMut<'a, T> {
    first: &'a mut [T],
    blocks: &'a mut [Block<T>],
    last: &'a mut [T],
}

impl<'a, T> BlockRangeMut<'a, T> {
    fn new(first: &'a mut [T], blocks: &'a mut [Block<T>], last: &'a mut [T]) -> Self {
        Self { first, blocks, last }
    }

    /// Splits at a rank relative to this view, as for slices.
    ///
    /// The resulting views can be sent to independent scoped workers.
    /// Panics if `mid` exceeds the length.
    pub fn split_at(self, mid: usize) -> (Self, Self) {
        let Self { first, blocks, last } = self;
        if mid < first.len() {
            let (a, b) = first.split_at_mut(mid);
            return (Self::new(a, &mut [], &mut []), Self::new(b, blocks, last));
        }
        let inside = mid - first.len();
        if let Some(head) = blocks.first() {
            let start = head.start;
            let boundary = blocks.partition_point(|block| block.end() - start <= inside);
            if boundary < blocks.len() {
                let (before, after) = blocks.split_at_mut(boundary);
                let (block, after) = after.split_first_mut().expect("split block");
                let (a, b) = block.values.split_at_mut(inside - (block.start - start));
                return (Self::new(first, before, a), Self::new(b, after, last));
            }
            let inside_last = inside - (blocks.last().expect("nonempty blocks").end() - start);
            let (a, b) = last.split_at_mut(inside_last);
            return (Self::new(first, blocks, a), Self::new(b, &mut [], &mut []));
        }
        let (a, b) = last.split_at_mut(inside);
        (Self::new(first, blocks, a), Self::new(b, &mut [], &mut []))
    }

    /// Visits the disjoint contiguous slices in preorder.
    pub fn into_chunks(self) -> impl Iterator<Item = &'a mut [T]> {
        core::iter::once(self.first)
            .chain(self.blocks.iter_mut().map(|block| block.values.as_mut_slice()))
            .chain(core::iter::once(self.last))
            .filter(|chunk| !chunk.is_empty())
    }

    /// Reborrows the disjoint contiguous slices in preorder.
    pub fn chunks_mut(&mut self) -> impl Iterator<Item = &mut [T]> {
        BlockRangeMut::new(self.first, self.blocks, self.last).into_chunks()
    }
}

#[cfg(test)]
mod tests;
