//! Commit preflighted authored changes and retire old allocations.

use super::*;
use crate::tree::DirtyBitmap;

impl Tree {
    pub fn apply(&mut self, mut tx: Transaction) -> Result<(TreeReceipt, TreeDelta), RejectedTransaction> {
        let (revision, topology) = match self.preflight(&tx) {
            Ok(accepted) => accepted,
            Err(reason) => return Err(RejectedTransaction { reason, tx: Box::new(tx) }),
        };
        let mut delta = TreeDelta::default();
        let receipt = self.commit_transaction(&mut tx, revision, topology, &mut delta);
        Ok((receipt, delta))
    }

    /// Commit the current batch and reuse its operation storage for the next batch.
    pub fn apply_builder(&mut self, batch: &mut TxBuilder, delta: &mut TreeDelta) -> Result<TreeReceipt, RejectedTransaction> {
        let (revision, topology) = match self.preflight(&batch.0) {
            Ok(accepted) => accepted,
            Err(reason) => {
                let rejected = std::mem::replace(batch, self.transaction()).finish();
                return Err(RejectedTransaction { reason, tx: Box::new(rejected) });
            }
        };
        delta.clear();
        let receipt = self.commit_transaction(&mut batch.0, revision, topology, delta);
        batch.0.base_rev = revision;
        batch.0.batch_ns = TxBuilder::next_namespace(batch.0.tree);
        Ok(receipt)
    }

    fn preflight(&self, tx: &Transaction) -> Result<(TreeRev, StagedTopology), TreeError> {
        if tx.tree != self.id() {
            return Err(TreeError::WrongTree);
        }
        if tx.base_rev != self.revision() {
            return Err(TreeError::StaleRevision);
        }
        let revision = if tx.ops.is_empty() && tx.specs.is_empty() {
            self.revision()
        } else {
            TreeRev(self.revision().0.checked_add(1).ok_or(TreeError::RevisionExhausted)?)
        };
        let topology =
            Preflight { tree: self, tx, topology: StagedTopology::default(), retirement_cache: Default::default() }.validate()?;
        // Reserve every authored allocation before mutating the tree.
        // Inline link replacements can release more slots during commit.
        let needed = tx.ops.iter().fold(tx.specs.len(), |needed, op| match op {
            TxOp::Change(_, NodeChange::RichText(rich)) => needed.saturating_add(rich.links.len()),
            _ => needed,
        });
        if needed > self.nodes.available() {
            return Err(TreeError::EntityCapacityExhausted);
        }
        Ok((revision, topology))
    }

    fn commit_transaction(
        &mut self,
        tx: &mut Transaction,
        revision: TreeRev,
        topology: StagedTopology,
        delta: &mut TreeDelta,
    ) -> TreeReceipt {
        let focus_ancestors = self.focus_ancestors();
        self.logical_ancestry.begin_edit();
        let changed_edges = !topology.changed_mounts.is_empty() || !topology.placements.is_empty() || !topology.parked.is_empty();
        let selections = self.selection_projections().collect();
        let receipt =
            TreeReceipt { revision, batch_ns: tx.batch_ns, created: tx.specs.drain(..).map(|spec| self.allocate(spec, delta)).collect() };
        let resolve = |node| match node {
            NodeRef::Existing { id, .. } => id,
            NodeRef::Pending(pending) => receipt.node(pending).expect("preflight validated pending node"),
        };

        delta.animations.extend(tx.animations.drain().map(|(node, animation)| (resolve(node), animation)));
        let mut style_roots = DirtyBitmap::default();
        let mut theme_roots = DirtyBitmap::default();
        let mut portals: Vec<_> =
            topology.changed_mounts.iter().copied().map(resolve).map(|portal| (portal, self.portal_owner(portal))).collect();
        portals.sort_unstable();
        // Remove old edges before adding new ones. Each intermediate Bloom update
        // then sees a subset of either the old or the preflighted final graph.
        for &(portal, _) in &portals {
            self.unindex_portal(portal);
        }
        let mut scroll_shifts = Vec::new();
        for op in tx.ops.drain(..) {
            if let TxOp::Change(node, change) = op {
                if let NodeChange::AdjustVirtualScroll { shift, follow_tail } = change {
                    scroll_shifts.push((resolve(node), shift, follow_tail));
                } else {
                    self.commit_change(resolve(node), change, &resolve, &mut style_roots, &mut theme_roots, delta);
                }
            }
        }
        let mut parked: Vec<_> = topology.parked.into_iter().map(resolve).collect();
        parked.sort_unstable();
        for node in parked {
            self.park(node, delta);
        }
        let mut changed_parent = DirtyBitmap::default();
        for &(parent, _, child) in &topology.placements {
            let child = resolve(child);
            if self.physical_parent(child).is_some_and(|previous| previous != resolve(parent)) {
                changed_parent.insert(child);
            }
            self.detach(child, delta);
        }
        for (portal, old_owner) in portals {
            self.index_portal(portal);
            changed_parent.insert(portal);
            if self.portal_owner(portal) != old_owner {
                style_roots.insert(portal);
            }
        }
        let retirements = topology.retirements.into_iter().map(|(node, mode)| (resolve(node), mode)).collect();
        self.retire_subtrees(topology.retire_order.into_iter().map(resolve).collect(), &retirements, delta);
        for (parent, index, child) in topology.placements {
            let child = resolve(child);
            self.attach(resolve(parent), index, child, delta);
            style_roots.insert(child);
        }
        for node in changed_parent.iter() {
            self.logical_semantics_changed(node, delta);
        }
        self.cancel_replaced_exits(delta);
        // Inline links are created or retired by text edits, even without authored edges.
        self.logical_ancestry.finish_edit(changed_edges || !delta.created.is_empty() || !delta.retired.is_empty());
        if !focus_ancestors.is_empty() && !(delta.topology_dirty.is_empty() && delta.overlay_dirty.is_empty()) {
            self.reconcile_focus_states(focus_ancestors, self.focus_visible(), &mut style_roots, delta);
        }
        self.resolve_dirty_styles(style_roots, theme_roots, delta);
        for (node, shift, follow_tail) in scroll_shifts {
            self.adjust_virtual_scroll(node, shift, delta);
            if let Some(follow_tail) = follow_tail {
                let op = if follow_tail {
                    crate::tree::RuntimeOp::ResumeFollowTail { node }
                } else {
                    crate::tree::RuntimeOp::ReleaseFollowTail { node }
                };
                delta.merge(self.apply_runtime(op));
            }
        }
        self.reconcile_focus(delta);
        self.revalidate_selection(selections, delta);
        self.rebuild_child_orders(delta);
        self.rev = revision;
        receipt
    }
}
