//! Commit and activate reusable authored transaction batches.

use super::{FeedbackSignal, PendingEdit, WindowRuntime};
use crate::runtime::arena::ReactiveWorld;
use crate::tree::tables::HandlerKind;
use crate::tree::transaction::RejectedTransaction;
use crate::tree::{NodeChange, NodeRef, RuntimeOp, TreeReceipt};

impl WindowRuntime {
    // Bind each preview boundary once. Descendants use the retained condition context.
    fn bind_input_mode_preview(&mut self, world: &mut ReactiveWorld, parent: NodeRef, child: NodeRef) {
        use crate::runtime::env::{InputMode, InputModePreview};

        let scope = |node| match node {
            NodeRef::Pending(pending) => {
                let index = self.work.created.binary_search_by_key(&pending.index(), |(_, key)| key.index()).ok()?;
                let (scope, key) = self.work.created[index];
                (key == pending).then_some(scope)
            }
            NodeRef::Existing { id, .. } => self.node_scopes.get(&id).copied(),
        };
        let NodeRef::Pending(_) = child else { return };
        let Some(child_scope) = scope(child) else { return };
        let Some(InputModePreview(mode)) = world.context(child_scope) else { return };
        if scope(parent).and_then(|scope| world.context::<InputModePreview>(scope)).is_some_and(|preview| preview.0.id() == mode.id()) {
            return;
        }
        let change = move |read: &mut crate::runtime::ReadCx<'_>| NodeChange::InputModePreview(read.get(mode) == InputMode::Touch);
        self.tx.change(child, change(&mut world.read()));
        self.work.bindings.push((child_scope, super::ScopedBinding { node: child, call: Box::new(move |read| vec![change(read)]) }));
    }

    pub(crate) fn commit_tree(&mut self, world: &mut ReactiveWorld) -> Result<(), RejectedTransaction> {
        let edit = self.edit.take();
        let mut editor_update = None;
        if let Some(PendingEdit { node, mut proposal, staged, mut rich }) = edit {
            let accepted = match staged.as_deref() {
                Some(value) => proposal.matches_value(value),
                None => self.tree.editor(node).is_some_and(|editor| proposal.matches_retained(editor)),
            };
            if accepted && let Some(rich) = rich.take() {
                proposal.set_rich_text(*rich);
            }
            editor_update = Some((node, proposal.into_update(accepted)));
            if !accepted && !self.is_retiring(self.tree.node_ref(node)) {
                if let Some(value) = staged {
                    self.tx.change(self.tree.node_ref(node), NodeChange::EditorValue(value));
                }
                if let Some(rich) = rich {
                    self.tx.change(self.tree.node_ref(node), NodeChange::EditorRichText(rich));
                }
            }
        }
        let mut places = std::mem::take(&mut self.work.places);
        for (parent, index, child) in places.drain(..) {
            if !self.work.parked.contains(&child) && !self.is_retiring(child) {
                if self.authoring.has_input_mode_previews {
                    self.bind_input_mode_preview(world, parent, child);
                }
                self.tx.place(parent, index, child);
            }
        }
        self.work.places = places;
        let mut parked = std::mem::take(&mut self.work.parked);
        for node in parked.drain() {
            if !self.is_retiring(node) {
                self.tx.park(node);
            }
        }
        self.work.parked = parked;
        let mut shifts = std::mem::take(&mut self.work.virtual_scroll_shifts);
        for (node, (shift, follow_tail)) in shifts.drain() {
            if !self.is_retiring(node) {
                self.tx.change(node, NodeChange::AdjustVirtualScroll { shift, follow_tail });
            }
        }
        self.work.virtual_scroll_shifts = shifts;
        let mut commands = std::mem::take(&mut self.work.commands);
        for (node, slot) in commands.drain() {
            if !self.is_retiring(node) {
                self.tx.change(node, NodeChange::Commands(Box::new(slot)));
            }
        }
        self.work.commands = commands;
        self.work.parents.clear();
        self.work.portal_owners.clear();
        self.work.retire_nodes.clear();
        self.work.retirement_cache.get_mut().clear();
        self.work.place_by_child.clear();

        if !self.tx.is_empty() {
            let result = self.tree.apply_builder(&mut self.tx, &mut self.transaction_delta);
            self.resolve_mount_state(world, result.as_ref().ok());
            let receipt = result?;
            self.transaction_count = self.transaction_count.checked_add(1).expect("transaction count exhausted");
            let mut delta = std::mem::take(&mut self.transaction_delta);
            self.invalidate_node_handles(world, &delta);
            self.merge_delta_from(&mut delta);
            self.transaction_delta = delta;
            self.activate(receipt);
        } else {
            self.resolve_mount_state(world, None);
        }
        if let Some((node, update)) = editor_update {
            self.apply(RuntimeOp::EditorApply { node, update });
        }
        Ok(())
    }

    fn activate(&mut self, receipt: TreeReceipt) {
        for (scope, pending) in self.work.element_scopes.drain(..) {
            if let Some(node) = receipt.node(pending) {
                self.element_scopes.insert(node, scope);
            } else {
                self.work.retire_scopes.push(scope);
            }
        }
        for (scope, pending) in self.work.created.drain(..) {
            if let Some(node) = receipt.node(pending) {
                self.node_scopes.insert(node, scope);
            }
        }
        let resolve = |node: &mut NodeRef| {
            if let NodeRef::Pending(pending) = *node
                && let Some(id) = receipt.node(pending)
            {
                *node = self.tree.node_ref(id);
            }
        };
        for (mut node, semantics) in self.work.agent_semantics.drain(..) {
            resolve(&mut node);
            if let NodeRef::Existing { tree, id } = node
                && tree == self.tree.id()
                && (self.tree.is_live(id) || self.tree.is_parked(id))
            {
                self.agent_semantics.insert(id, semantics);
            }
        }
        self.handlers.retain(|&id, handler| {
            resolve(&mut handler.node);
            matches!(handler.node, NodeRef::Existing { id: node, .. } if (self.tree.is_live(node) || self.tree.is_parked(node)) && if handler.kind == HandlerKind::Command {
                self.tree.commands(node).is_some_and(|slot| slot.commands.iter().any(|entry| entry.1 == id))
            } else {
                self.tree.handler(node, handler.kind) == Some(id)
            })
        });
        for binding in self.bindings.values_mut().chain(self.work.bindings.iter_mut().map(|(_, binding)| binding)) {
            resolve(&mut binding.node);
        }
        for (_, node) in &mut self.virtual_viewports {
            resolve(node);
        }
        self.feedback.retain_mut(|feedback| {
            resolve(&mut feedback.node);
            matches!(feedback.signal, FeedbackSignal::Editor(_))
                || matches!(feedback.node, NodeRef::Existing { id, .. } if self.tree.is_live(id) || self.tree.is_parked(id))
        });
        self.reveal.retain_mut(|reveal| {
            resolve(&mut reveal.node);
            matches!(reveal.node, NodeRef::Existing { id, .. } if self.tree.is_live(id) || self.tree.is_parked(id))
        });
        self.copy_rows.retain_mut(|copy| {
            resolve(&mut copy.node);
            matches!(copy.node, NodeRef::Existing { id, .. } if self.tree.is_live(id) || self.tree.is_parked(id))
        });
        self.copy_formats.retain_mut(|copy| {
            resolve(&mut copy.node);
            matches!(copy.node, NodeRef::Existing { id, .. } if self.tree.is_live(id) || self.tree.is_parked(id))
        });
        for callback in self.work.after.drain(..) {
            callback(&receipt);
        }
    }
}
