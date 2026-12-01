//! Paint-order preorder and constant-time subtree intervals.

use crate::paint_order;
use octara_kernel::BlockFlatTree;
use octara_model::identity::EntityMap;
use octara_tree::{DirtyBitmap, NodeId, NodeKind, Tree, TreeDelta};
use smallvec::SmallVec;
#[cfg(feature = "a11y")]
use std::ops::Range;

pub(super) const LINK: u16 = 1;
pub(super) const OVERLAY_ROOT: u16 = 2;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FlatNode {
    pub node: NodeId,
    pub subtree_end: u32,
    pub depth: u16,
    pub flags: u16,
}

#[derive(Clone, Copy)]
pub(super) struct PaintNode {
    pub(super) node: NodeId,
    pub(super) flags: u16,
    z: i32,
}

#[derive(Default)]
pub(super) struct Topology {
    nodes: BlockFlatTree<PaintNode>,
    ranks: EntityMap<u32>,
}

impl Topology {
    pub(super) fn rebuild(&self, tree: &Tree, delta: &TreeDelta) -> Self {
        let mut branches = DirtyBitmap::default();
        for node in delta.topology_dirty.iter().chain(self.reordered_parents(tree, delta)) {
            let mut next = Some(node);
            while let Some(node) = next.filter(|&node| branches.insert(node)) {
                next = tree.physical_parent(node);
            }
        }

        let mut ranks = EntityMap::default();
        let mut pending = SmallVec::<[_; 16]>::new();
        pending.push((tree.root(), 0));
        let mut cached = self.nodes.preorder(0..0);
        let mut cached_root = (0, 0);
        let preorder = std::iter::from_fn(|| {
            if let Some((depth, &entry)) = cached.next() {
                let (old_root, new_root) = cached_root;
                return Some((new_root + (depth - old_root), entry));
            }
            let (node, depth) = pending.pop()?;
            let z = tree.stacking_key(node).1;
            if !branches.contains(&node)
                && let Some(rank) = self.rank(node)
            {
                let range = self.nodes.subtree_range(rank as usize).expect("cached paint subtree");
                let mut entries = self.nodes.preorder(range);
                let (old_depth, &entry) = entries.next().expect("cached paint root");
                cached = entries;
                cached_root = (old_depth, depth);
                return Some((depth, PaintNode { z, ..entry }));
            }
            let flags = if node == tree.overlay_root() {
                OVERLAY_ROOT
            } else if tree.node(node).is_some_and(|core| core.kind == NodeKind::Link) {
                LINK
            } else {
                0
            };
            pending.extend(paint_order(tree, node).iter().rev().map(|&child| (child, depth + 1)));
            Some((depth, PaintNode { node, flags, z }))
        });
        let nodes = BlockFlatTree::from_preorder(preorder.enumerate().map(|(rank, (depth, entry))| {
            ranks.insert(entry.node, rank as u32);
            (depth, entry)
        }))
        .expect("paint-order preorder");
        Self { nodes, ranks }
    }

    fn reordered_parents<'a>(&'a self, tree: &'a Tree, delta: &'a TreeDelta) -> impl Iterator<Item = NodeId> + 'a {
        delta.paint_dirty.iter().filter_map(move |node| {
            let rank = self.rank(node)?;
            if self.paint_node(rank).z != tree.stacking_key(node).1 { tree.physical_parent(node) } else { None }
        })
    }

    pub(super) fn changed(&self, tree: &Tree, delta: &TreeDelta) -> bool {
        self.nodes.get(0).is_none_or(|root| root.node != tree.root())
            || !delta.topology_dirty.is_empty()
            || self.reordered_parents(tree, delta).next().is_some()
    }

    pub(super) fn len(&self) -> usize {
        self.nodes.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub(super) fn rank(&self, node: NodeId) -> Option<u32> {
        self.ranks.get(node).copied()
    }

    pub(super) fn paint_node(&self, rank: u32) -> PaintNode {
        *self.nodes.get(rank as usize).expect("paint-order rank")
    }

    pub(super) fn node(&self, rank: u32) -> FlatNode {
        let (depth, entry, end) = self.nodes.entry(rank as usize).expect("paint-order rank");
        FlatNode { node: entry.node, subtree_end: end as u32, depth: depth.min(u16::MAX as u32) as u16, flags: entry.flags }
    }

    pub(super) fn subtree_end(&self, rank: u32) -> u32 {
        self.nodes.subtree_range(rank as usize).expect("paint-order subtree").end as u32
    }

    pub(super) fn is_within(&self, rank: u32, ancestor: u32) -> bool {
        ancestor <= rank && rank < self.subtree_end(ancestor)
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = PaintNode> + '_ {
        self.nodes.chunks().flatten().copied()
    }

    #[cfg(feature = "a11y")]
    pub(super) fn range(&self, range: Range<u32>) -> impl Iterator<Item = NodeId> + '_ {
        self.nodes.preorder(range.start as usize..range.end as usize).map(|(_, entry)| entry.node)
    }
}
