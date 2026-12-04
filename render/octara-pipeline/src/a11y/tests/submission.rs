use super::*;

#[test]
fn a_submitted_tree_never_announces_focus_from_an_overwritten_frame() {
    let mut tree = tree();
    let publication = AccessPublication::for_window_host();
    publication.set_active(AccessibilityConsumer::Platform, true);
    let mut projector = Projection::new();
    projector.access = AccessKitProjector::new(publication.clone());

    let mut project = |tree: &Tree, delta: &TreeDelta| {
        projector.project(tree, delta, true);
        projector.layout.commit_stage();
        projector.text.commit_stage();
        projector.access.commit().unwrap()
    };
    project(&tree, &tree.initial_delta());
    let accepted = |version| super::super::AccessibilityCommit {
        version,
        context: publication.context().unwrap(),
        update: std::sync::Arc::new(publication.snapshot_full().unwrap()),
    };
    let original = accepted(1);
    publication.publish_sampled(&original);
    assert_eq!(publication.take_platform_commits().len(), 1);

    let mut tx = tree.transaction();
    let transient = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(transient, NodeChange::Semantics(Box::new(SemanticsSlot { role: Some(Role::Button), ..Default::default() })));
    tx.change(transient, NodeChange::Flags(NodeFlags::FOCUSABLE));
    tx.change(transient, style([StyleProp::Width(80.into()), StyleProp::Height(40.into())]));
    tx.place(tree.node_ref(tree.root()), 0, transient);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let transient = receipt.node(transient).unwrap();
    delta.merge(tree.apply_runtime(RuntimeOp::SetFocus { node: Some(transient), visible: true }));
    assert_eq!(project(&tree, &delta).focus, node_identity(transient));
    assert!(publication.take_platform_commits().is_empty());

    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(transient), Retirement::Destroy);
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    project(&tree, &delta);
    let current = accepted(3);
    publication.publish_sampled(&current);
    assert!(publication.take_platform_commits().is_empty(), "the skipped focus never reached the platform");
    assert_ne!(current.update.focus, node_identity(transient));
    assert!(current.update.nodes.iter().all(|(id, _)| *id != node_identity(transient)));
}

#[test]
fn logical_retirement_publishes_the_removed_child_and_focus_before_sampling() {
    use octara_core::model::motion::Transition;
    use std::{sync::Arc, time::Duration};

    let mut tree = tree();
    let mut engine = crate::NativeEngine::new(Default::default());
    let viewport = WindowViewport { size: Size::new(160.0, 90.0), scale: 1.0, ..Default::default() };
    let mut tx = tree.transaction();
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(child, NodeChange::Semantics(Box::new(SemanticsSlot { role: Some(Role::Button), ..Default::default() })));
    tx.change(child, NodeChange::Flags(NodeFlags::FOCUSABLE));
    tx.change(
        child,
        style([StyleProp::Width(80.into()), StyleProp::Height(40.into()), StyleProp::Transition(Arc::new(Transition::fade()))]),
    );
    tx.place(tree.node_ref(tree.root()), 0, child);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let child = receipt.node(child).unwrap();
    delta.merge(tree.initial_delta());
    delta.merge(tree.apply_runtime(RuntimeOp::SetFocus { node: Some(child), visible: true }));
    use octara_core::runtime::HostEngine;
    engine.set_accessibility_active(&tree, AccessibilityConsumer::Platform, true);
    engine.project(&tree, &delta, viewport, 0.0).unwrap();
    engine.commit(&mut tree, viewport, Duration::ZERO);
    assert_eq!(engine.snapshot_full().unwrap().focus, node_identity(child));
    engine.take_accessibility_commits();

    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(child), Retirement::Exit);
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport, 0.1).unwrap();
    engine.commit(&mut tree, viewport, Duration::from_millis(100));
    assert!(engine.submitted().is_none());
    let commits = engine.take_accessibility_commits();
    assert_eq!(commits.len(), 1);
    let update = &commits[0].update;
    assert_ne!(update.focus, node_identity(child));
    assert!(!update.nodes.is_empty());
    assert!(update.nodes.iter().all(|(_, node)| !node.children().contains(&node_identity(child))));
    assert!(engine.accessibility_target(node_identity(child)).is_none());
}
