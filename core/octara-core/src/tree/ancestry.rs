//! Cached lowest common ancestors in the authored forest.

use crate::kernel::Lca;
use crate::tree::{NodeId, Tree};
use std::sync::OnceLock;

#[derive(Default)]
pub(crate) struct LogicalAncestry {
    snapshot: OnceLock<Lca>,
    epoch: u64,
    interaction_epoch: u64,
    editing: bool,
}

impl LogicalAncestry {
    pub(crate) fn begin_edit(&mut self) {
        debug_assert!(!self.editing);
        self.editing = true;
    }

    pub(crate) fn finish_edit(&mut self, changed: bool) {
        if changed {
            self.snapshot.take();
            self.epoch = self.epoch.checked_add(1).expect("logical ancestry epoch exhausted");
        }
        self.editing = false;
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }

    pub(crate) fn interaction_epoch(&self) -> u64 {
        self.interaction_epoch
    }

    pub(crate) fn interaction_changed(&mut self) {
        self.interaction_epoch = self.interaction_epoch.checked_add(1).expect("interaction epoch exhausted");
    }
}

impl Tree {
    pub(crate) fn logical_common_ancestor(&self, a: NodeId, b: NodeId) -> Option<NodeId> {
        self.node(a)?;
        self.node(b)?;
        if a == b {
            return Some(a);
        }
        if self.logical_ancestry.editing {
            // Multi-op transactions can temporarily hold edges from two forests.
            // A live query during those edits must use the current parent links.
            let a_depth = self.logical_ancestors(a).count();
            let b_depth = self.logical_ancestors(b).count();
            return self
                .logical_ancestors(a)
                .skip(a_depth.saturating_sub(b_depth))
                .zip(self.logical_ancestors(b).skip(b_depth.saturating_sub(a_depth)))
                .find_map(|(left, right)| (left == right).then_some(left));
        }
        let snapshot = self.logical_ancestry.snapshot.get_or_init(|| {
            let len = self.nodes().map(|(node, _)| node.index() as usize + 1).max().unwrap_or(0);
            let mut parents = vec![None; len];
            for (node, _) in self.nodes() {
                parents[node.index() as usize] = self.logical_parent(node).filter(|&parent| self.node(parent).is_some()).map(NodeId::index);
            }
            Lca::from_parents(&parents).expect("validated logical forest")
        });
        self.entity_at(snapshot.query(a.index(), b.index())?)
    }
}
