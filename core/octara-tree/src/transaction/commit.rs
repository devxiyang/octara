//! Commit preflighted authored changes and retire old allocations.

use super::*;
use crate::DirtyBitmap;

impl Tree {
    pub fn apply(&mut self, tx: Transaction) -> Result<(TreeReceipt, TreeDelta), RejectedTransaction> {
        let preflight = || {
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
                Preflight { tree: self, tx: &tx, topology: StagedTopology::default(), retirement_cache: Default::default() }.validate()?;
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
        };
        let (revision, topology) = match preflight() {
            Ok(accepted) => accepted,
            Err(reason) => return Err(RejectedTransaction { reason, tx: Box::new(tx) }),
        };

        let focus_ancestors = self.focus_ancestors();
        self.logical_ancestry.begin_edit();
        let changed_edges = !topology.changed_mounts.is_empty() || !topology.placements.is_empty() || !topology.parked.is_empty();
        let selections = self.selection_projections().collect();
        let mut delta = TreeDelta::default();
        let receipt = TreeReceipt {
            revision,
            batch_ns: tx.batch_ns,
            created: tx.specs.into_iter().map(|spec| self.allocate(spec, &mut delta)).collect(),
        };
        let resolve = |node| match node {
            NodeRef::Existing { id, .. } => id,
            NodeRef::Pending(pending) => receipt.node(pending).expect("preflight validated pending node"),
        };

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
        for op in tx.ops {
            if let TxOp::Change(node, change) = op {
                if let NodeChange::AdjustVirtualScroll { shift, follow_tail } = change {
                    scroll_shifts.push((resolve(node), shift, follow_tail));
                } else {
                    self.commit_change(resolve(node), change, &resolve, &mut style_roots, &mut theme_roots, &mut delta);
                }
            }
        }
        let mut parked: Vec<_> = topology.parked.into_iter().map(resolve).collect();
        parked.sort_unstable();
        for node in parked {
            self.park(node, &mut delta);
        }
        let mut changed_parent = DirtyBitmap::default();
        for &(parent, _, child) in &topology.placements {
            let child = resolve(child);
            if self.physical_parent(child).is_some_and(|previous| previous != resolve(parent)) {
                changed_parent.insert(child);
            }
            self.detach(child, &mut delta);
        }
        for (portal, old_owner) in portals {
            self.index_portal(portal);
            changed_parent.insert(portal);
            if self.portal_owner(portal) != old_owner {
                style_roots.insert(portal);
            }
        }
        let retirements = topology.retirements.into_iter().map(|(node, mode)| (resolve(node), mode)).collect();
        self.retire_subtrees(topology.retire_order.into_iter().map(resolve).collect(), &retirements, &mut delta);
        for (parent, index, child) in topology.placements {
            let child = resolve(child);
            self.attach(resolve(parent), index, child, &mut delta);
            style_roots.insert(child);
        }
        for node in changed_parent.iter() {
            self.logical_semantics_changed(node, &mut delta);
        }
        self.cancel_replaced_overlay_exits(&mut delta);
        // Inline links are created or retired by text edits, even without authored edges.
        self.logical_ancestry.finish_edit(changed_edges || !delta.created.is_empty() || !delta.retired.is_empty());
        if !focus_ancestors.is_empty() && !(delta.topology_dirty.is_empty() && delta.overlay_dirty.is_empty()) {
            self.reconcile_focus_states(focus_ancestors, self.focus_visible(), &mut style_roots, &mut delta);
        }
        self.resolve_dirty_styles(style_roots, theme_roots, &mut delta);
        for (node, shift, follow_tail) in scroll_shifts {
            self.adjust_virtual_scroll(node, shift, &mut delta);
            if let Some(follow_tail) = follow_tail {
                let op =
                    if follow_tail { crate::RuntimeOp::ResumeFollowTail { node } } else { crate::RuntimeOp::ReleaseFollowTail { node } };
                delta.merge(self.apply_runtime(op));
            }
        }
        self.reconcile_focus(&mut delta);
        self.revalidate_selection(selections, &mut delta);
        self.rev = revision;
        Ok((receipt, delta))
    }
}
