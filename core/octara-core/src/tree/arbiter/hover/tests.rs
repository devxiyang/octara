use super::*;
use crate::tree::transaction::OverlaySpec;
use crate::tree::{NodeChange, NodeContent, NodeSpec, Retirement, RuntimeOp};

fn tree() -> Tree {
    Tree::new(TreeId::new([1, 2], 1), Default::default())
}

fn moves(tree: &Tree, arbiter: &mut InteractionArbiter, hit: NodeId) -> Vec<(NodeId, bool)> {
    hover_changes(arbiter.update_hover(tree, Some(tree.guard(hit))))
}

fn hover_changes(decision: InteractionDecision) -> Vec<(NodeId, bool)> {
    decision
        .operations
        .into_iter()
        .map(|op| {
            let RuntimeOp::SetState { node, state: State::HOVER, on } = op else { panic!("expected hover transition") };
            (node, on)
        })
        .collect()
}

#[test]
fn stable_hover_switches_only_the_changed_branch() {
    let mut tree = tree();
    let root = tree.root();
    let mut tx = tree.transaction();
    let parent = tx.create(NodeSpec::new(NodeContent::Box));
    let first = tx.create(NodeSpec::new(NodeContent::Box));
    let second = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(parent, NodeChange::Flags(NodeFlags::HOVER_ALONE));
    tx.place(tree.node_ref(root), 0, parent);
    tx.place(parent, 0, first);
    tx.place(parent, 1, second);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let [parent, first, second] = [parent, first, second].map(|node| receipt.node(node).unwrap());
    let mut arbiter = InteractionArbiter::default();
    assert_eq!(moves(&tree, &mut arbiter, first), [(first, true), (root, true)]);
    assert_eq!(moves(&tree, &mut arbiter, second), [(first, false), (second, true)]);
    assert_eq!(moves(&tree, &mut arbiter, parent), [(second, false), (parent, true)]);
    assert_eq!(moves(&tree, &mut arbiter, first), [(parent, false), (first, true)]);
    assert!(moves(&tree, &mut arbiter, first).is_empty());
}

#[test]
fn portal_reparenting_preserves_hover_on_the_moved_node() {
    let mut tree = tree();
    let root = tree.root();
    let mut tx = tree.transaction();
    let first = tx.create(NodeSpec::new(NodeContent::Box));
    let second = tx.create(NodeSpec::new(NodeContent::Box));
    let portal = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    tx.place(tree.node_ref(root), 0, first);
    tx.place(tree.node_ref(root), 1, second);
    tx.place(tree.node_ref(tree.overlay_root()), 0, portal);
    tx.place(portal, 0, child);
    tx.change(portal, NodeChange::Overlay(OverlaySpec { mount: Some((first.into(), 1)), ..Default::default() }));
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let [first, second, portal, child] = [first, second, portal, child].map(|node| receipt.node(node).unwrap());
    let mut arbiter = InteractionArbiter::default();
    assert!(tree.is_logically_owned_by(child, first));
    assert_eq!(moves(&tree, &mut arbiter, child), [(child, true), (portal, true), (first, true), (root, true)]);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(portal), NodeChange::Overlay(OverlaySpec { mount: Some((tree.node_ref(second), 1)), ..Default::default() }));
    tree.apply(tx.finish()).unwrap();
    assert!(!tree.is_logically_owned_by(child, first));
    assert!(tree.is_logically_owned_by(child, second));
    assert_eq!(moves(&tree, &mut arbiter, child), [(first, false), (second, true)]);
    assert_eq!(moves(&tree, &mut arbiter, second), [(child, false), (portal, false)]);
}

#[test]
fn retired_hover_does_not_alias_a_reused_slot() {
    let mut tree = tree();
    let root = tree.root();
    let mut tx = tree.transaction();
    let first = tx.create(NodeSpec::new(NodeContent::Box));
    tx.place(tree.node_ref(root), 0, first);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let first = receipt.node(first).unwrap();
    let mut arbiter = InteractionArbiter::default();
    assert!(tree.is_logically_owned_by(first, root));
    assert_eq!(moves(&tree, &mut arbiter, first), [(first, true), (root, true)]);

    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(first), Retirement::Destroy);
    tree.apply(tx.finish()).unwrap();
    let mut tx = tree.transaction();
    let replacement = tx.create(NodeSpec::new(NodeContent::Box));
    tx.place(tree.node_ref(root), 0, replacement);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let replacement = receipt.node(replacement).unwrap();
    assert_eq!(first.index(), replacement.index());
    assert_ne!(first, replacement);
    assert!(!tree.is_logically_owned_by(first, root));
    assert!(tree.is_logically_owned_by(replacement, root));
    assert_eq!(moves(&tree, &mut arbiter, replacement), [(first, false), (replacement, true)]);
}

#[test]
fn focus_path_keeps_shared_ancestors_active_and_updates_endpoint_flags() {
    let mut tree = tree();
    let mut tx = tree.transaction();
    let parent = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    for node in [parent, child] {
        tx.change(node, NodeChange::Flags(NodeFlags::FOCUSABLE));
    }
    tx.place(tree.node_ref(tree.root()), 0, parent);
    tx.place(parent, 0, child);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let [parent, child] = [parent, child].map(|node| receipt.node(node).unwrap());
    tree.apply_runtime(RuntimeOp::SetFocus { node: Some(parent), visible: true });
    let expected = State::FOCUS_WITHIN | State::FOCUSED | State::FOCUS_VISIBLE;
    assert_eq!(tree.node(parent).unwrap().state & State::TREE_DERIVED, expected);

    let delta = tree.apply_runtime(RuntimeOp::SetFocus { node: Some(child), visible: true });
    assert_eq!(tree.node(parent).unwrap().state & State::TREE_DERIVED, State::FOCUS_WITHIN);
    assert_eq!(tree.node(child).unwrap().state & State::TREE_DERIVED, expected);
    assert!(!delta.semantics_dirty.contains(&tree.root()));

    tree.apply_runtime(RuntimeOp::SetFocus { node: Some(parent), visible: false });
    assert_eq!(tree.node(parent).unwrap().state & State::TREE_DERIVED, State::FOCUS_WITHIN | State::FOCUSED);
    assert!((tree.node(child).unwrap().state & State::TREE_DERIVED).is_empty());
}

#[test]
fn runtime_interaction_change_rechecks_the_retained_hover_prefix() {
    let mut tree = tree();
    let root = tree.root();
    let mut tx = tree.transaction();
    let parent = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    tx.place(tree.node_ref(root), 0, parent);
    tx.place(parent, 0, child);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let [parent, child] = [parent, child].map(|node| receipt.node(node).unwrap());
    let mut arbiter = InteractionArbiter::default();
    assert_eq!(moves(&tree, &mut arbiter, child), [(child, true), (parent, true), (root, true)]);
    assert!(arbiter.reconcile(&tree, std::time::Duration::ZERO).operations.is_empty());
    assert_eq!(arbiter.hover.checked, 3);

    tree.apply_runtime(RuntimeOp::SetState { node: parent, state: State::DISABLED, on: true });
    assert_eq!(hover_changes(arbiter.reconcile(&tree, std::time::Duration::ZERO)), [(child, false), (parent, false)]);
    assert!(arbiter.reconcile(&tree, std::time::Duration::ZERO).operations.is_empty());

    tree.apply_runtime(RuntimeOp::SetState { node: parent, state: State::DISABLED, on: false });
    assert_eq!(moves(&tree, &mut arbiter, child), [(child, true), (parent, true)]);
}
