//! Visibility and privacy rules shared by semantic projections.

use crate::tree::{DirtyBitmap, NodeFlags, NodeId, Tree};
use rustc_hash::FxHashSet;
use smallvec::SmallVec;

/// A snapshot of accessible nodes and the physical ancestors needed to reach them.
/// During a modal, ancestors outside the active scope carry topology only.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SemanticScope {
    pub modal: Option<NodeId>,
    members: DirtyBitmap,
    ancestors: DirtyBitmap,
}

impl SemanticScope {
    /// Whether the node may expose its own accessibility properties.
    pub fn exposes(&self, node: NodeId) -> bool {
        self.members.contains(&node)
    }

    /// Whether the projection needs the node for its semantics or for topology.
    pub fn includes(&self, node: NodeId) -> bool {
        self.exposes(node) || self.ancestors.contains(&node)
    }

    /// Iterate exposed nodes and their required physical ancestors once each.
    pub fn included(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.members.iter().chain(self.ancestors.iter().filter(|&node| !self.exposes(node)))
    }
}

impl Tree {
    /// Whether accessibility can traverse this node, before considering its ancestors or a modal.
    pub fn is_locally_accessible(&self, node: NodeId) -> bool {
        self.is_locally_shown(node)
            && self.overlay_target_shown(node)
            && self.node(node).is_some_and(|core| !core.flags.contains(NodeFlags::DECORATIVE))
            && !self.is_inert(node)
            && (node != self.overlay_root() || !self.children(node).is_empty())
    }

    /// Whether a node is accessible when the window has no active modal.
    pub fn is_accessible_without_modal(&self, mut node: NodeId) -> bool {
        while self.is_locally_accessible(node) {
            if node == self.root() {
                return true;
            }
            let Some(parent) = self.physical_parent(node) else { break };
            node = parent;
        }
        false
    }

    pub fn semantic_scope(&self) -> SemanticScope {
        self.semantic_scope_with_modal(self.front_modal())
    }

    /// Build a scope with a previously resolved front modal.
    pub fn semantic_scope_with_modal(&self, modal: Option<NodeId>) -> SemanticScope {
        let mut scope = SemanticScope { modal, ..SemanticScope::default() };
        let mut pending = vec![self.root()];
        while let Some(node) = pending.pop() {
            if !self.is_locally_accessible(node) {
                continue;
            }
            if modal.is_none_or(|modal| self.is_in_modal_scope(node, modal)) {
                scope.members.insert(node);
            }
            pending.extend(self.children(node));
        }

        scope.ancestors.insert(self.root());
        for node in scope.members.iter() {
            let mut parent = self.physical_parent(node);
            while let Some(id) = parent {
                if scope.members.contains(&id) || !scope.ancestors.insert(id) {
                    break;
                }
                parent = self.physical_parent(id);
            }
        }
        scope
    }
}

impl Tree {
    /// Decorative content is omitted from the semantic outline and cannot receive semantic actions.
    pub fn is_semantically_decorative(&self, node: NodeId) -> bool {
        self.any_semantic_ancestor(node, |id| self.node(id).is_some_and(|core| core.flags.contains(NodeFlags::DECORATIVE)))
    }

    /// Whether the node itself establishes a private semantic subtree.
    pub fn is_semantically_sensitive_root(&self, node: NodeId) -> bool {
        self.node(node).is_some_and(|core| core.flags.contains(NodeFlags::SENSITIVE))
            || self.editor(node).is_some_and(|editor| editor.is_secure())
    }

    /// Whether semantic observations must redact this node, including relocated descendants.
    pub fn is_semantically_sensitive(&self, node: NodeId) -> bool {
        self.any_semantic_ancestor(node, |id| self.is_semantically_sensitive_root(id))
    }

    fn any_semantic_ancestor(&self, node: NodeId, matches: impl Fn(NodeId) -> bool) -> bool {
        let mut current = Some(node);
        let mut deferred = SmallVec::<[NodeId; 4]>::new();
        // Most nodes have a single ancestry path. Only deduplicate when a portal branches it.
        let mut visited = None::<FxHashSet<NodeId>>;
        while let Some(node) = current {
            if visited.as_mut().is_some_and(|visited| !visited.insert(node)) {
                current = deferred.pop();
                continue;
            }
            if matches(node) {
                return true;
            }
            let parent = self.physical_parent(node).or_else(|| self.parked_owner(node));
            let owner = self.portal_owner(node);
            if let (Some(parent), Some(owner)) = (parent, owner)
                && parent != owner
            {
                visited.get_or_insert_default().insert(node);
                deferred.push(owner);
            }
            current = parent.or(owner).or_else(|| deferred.pop());
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::identity::TreeId;
    use crate::tree::{NodeChange, NodeContent, NodeRef, NodeSpec, transaction::OverlaySpec};

    #[test]
    fn privacy_follows_mixed_portal_and_physical_ancestry() {
        let mut tree = Tree::new(TreeId::new([4, 6], 1), Default::default());
        let root = tree.node_ref(tree.root());
        let overlay = tree.node_ref(tree.overlay_root());
        let mut tx = tree.transaction();
        let secret = tx.create(NodeSpec::new(NodeContent::Box));
        let owner = tx.create(NodeSpec::new(NodeContent::Box));
        let portal = tx.create(NodeSpec::new(NodeContent::Box));
        tx.change(secret, NodeChange::Flags(NodeFlags::SENSITIVE | NodeFlags::DECORATIVE));
        tx.place(root, 0, secret);
        tx.place(secret, 0, owner);
        tx.place(overlay, 0, portal);
        let mount = |owner: NodeRef| NodeChange::Overlay(OverlaySpec { mount: Some((owner, 0)), ..Default::default() });
        tx.change(owner, mount(root));
        tx.change(portal, mount(owner.into()));
        let (receipt, _) = tree.apply(tx.finish()).unwrap();
        let portal = receipt.node(portal).unwrap();
        assert!(tree.is_semantically_sensitive(portal));
        assert!(tree.is_semantically_decorative(portal));
        assert!(!tree.is_semantically_sensitive_root(portal));
        assert!(!tree.is_semantically_sensitive(tree.root()));
    }
}
