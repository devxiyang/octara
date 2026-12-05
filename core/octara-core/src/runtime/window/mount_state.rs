use super::{FeedbackSignal, MountCx, WindowRuntime};
use crate::model::geometry::Vec2;
use crate::model::identity::WindowId;
use crate::runtime::{ReactiveWorld, ReadCx, ScopedState, WriteCx};
use crate::tree::{NodeRef, Tree, TreeDelta, TreeReceipt, delta::RetiredNode, transaction::PendingNode};
use std::time::Duration;

/// A scope-owned reference to a pending or committed tree node.
#[doc(hidden)]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeHandle(ScopedState<MountedNode>);

struct MountedNode {
    window: WindowId,
    node: Option<NodeRef>,
}

impl MountedNode {
    fn resolve(&self, window: WindowId, tree: &Tree) -> Option<NodeRef> {
        if self.window != window {
            return None;
        }
        match self.node? {
            node @ NodeRef::Pending(_) => Some(node),
            node @ NodeRef::Existing { tree: owner, id } => (owner == tree.id() && tree.node(id).is_some()).then_some(node),
        }
    }
}

pub(super) struct PendingHandle {
    pending: PendingNode,
    handle: NodeHandle,
}

impl MountCx<'_> {
    #[doc(hidden)]
    pub fn retain_node(&mut self, node: NodeRef) -> NodeHandle {
        let mut mounted = MountedNode { window: self.window.id, node: Some(node) };
        mounted.node = mounted.resolve(self.window.id, &self.window.tree);
        let node = mounted.node;
        let handle = NodeHandle(self.alloc_scoped_state(mounted));
        match node {
            Some(NodeRef::Pending(pending)) => self.window.work.retained_nodes.push(PendingHandle { pending, handle }),
            Some(NodeRef::Existing { id, .. }) => {
                let handles = self.window.node_handles.entry(id).or_default();
                handles.retain(|handle| self.world.scoped_state(handle.0).is_some());
                handles.push(handle);
            }
            None => {}
        }
        handle
    }

    #[doc(hidden)]
    pub fn resolve_node(&self, handle: NodeHandle) -> Option<NodeRef> {
        self.scoped_state(handle.0)?.resolve(self.window.id, &self.window.tree)
    }

    /// Keep the staged absolute offset available until the transaction finishes.
    #[doc(hidden)]
    pub fn stage_virtual_scroll_adjustment(
        &mut self,
        node: NodeRef,
        pending: ScopedState<Option<Vec2>>,
        host_offset: Vec2,
        target: Vec2,
        restore_tail: Option<bool>,
    ) {
        *self.scoped_state_mut(pending).expect("live scroll adjustment") = Some(target);
        let shift = Vec2::new(target.x - host_offset.x, target.y - host_offset.y);
        if let Some(follow_tail) = restore_tail {
            self.restore_virtual_scroll(node, shift, follow_tail);
        } else {
            self.adjust_virtual_scroll(node, shift);
        }
        self.window.work.scroll_adjustments.push(pending);
    }
}

impl ReadCx<'_> {
    #[doc(hidden)]
    pub fn resolve_node(&self, handle: NodeHandle) -> Option<NodeRef> {
        self.scoped_state(handle.0)?.node
    }
}

impl WriteCx<'_> {
    #[doc(hidden)]
    pub fn resolve_node(&self, handle: NodeHandle) -> Option<NodeRef> {
        self.scoped_state(handle.0)?.resolve(self.window?, self.tree?)
    }
}

impl WindowRuntime {
    pub(super) fn resolve_mount_state(&mut self, world: &mut ReactiveWorld, receipt: Option<&TreeReceipt>) {
        for PendingHandle { pending, handle } in self.work.retained_nodes.drain(..) {
            if let Some(mounted) = world.scoped_state_mut(handle.0) {
                let id = receipt.and_then(|receipt| receipt.node(pending)).filter(|&id| self.tree.node(id).is_some());
                mounted.node = id.map(|id| self.tree.node_ref(id));
                if let Some(id) = id {
                    self.node_handles.entry(id).or_default().push(handle);
                }
            }
        }
        for pending in self.work.scroll_adjustments.drain(..) {
            if let Some(target) = world.scoped_state_mut(pending) {
                *target = None;
            }
        }
    }

    pub(super) fn invalidate_node_handles(&mut self, world: &mut ReactiveWorld, delta: &TreeDelta) {
        for retired in &delta.retired {
            if let RetiredNode::Destroyed(id) = retired
                && let Some(handles) = self.node_handles.remove(id)
            {
                for handle in handles {
                    if let Some(mounted) = world.scoped_state_mut(handle.0) {
                        mounted.node = None;
                    }
                }
            }
        }
    }

    pub(crate) fn abort_mount_state(&mut self, world: &mut ReactiveWorld) {
        self.resolve_mount_state(world, None);
        self.work.agent_semantics.clear();
    }

    pub(crate) fn sync_scroll_snapshots(&self, world: &mut ReactiveWorld, now: Duration) {
        if self.virtual_viewports.is_empty() {
            return;
        }
        for binding in &self.feedback {
            if let (NodeRef::Existing { id, .. }, FeedbackSignal::ScrollSnapshot(snapshot)) = (binding.node, &binding.signal)
                && self.tree.is_live(id)
                && let Some(state) = self.scroll_snapshot_at(id, now)
                && let Some(value) = world.scoped_state_mut(*snapshot)
            {
                *value = state;
            }
        }
    }
}
