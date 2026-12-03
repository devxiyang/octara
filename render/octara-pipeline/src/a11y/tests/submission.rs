use super::*;

#[test]
fn a_submitted_tree_never_announces_focus_from_an_overwritten_frame() {
    let mut tree = tree();
    let publication = AccessPublication::for_window_host();
    publication.set_active(AccessibilityConsumer::Platform, true);
    let mut projector = Projection::new();
    projector.access = AccessKitProjector::new(publication.clone());

    let mut project = |tree: &Tree, delta: &TreeDelta, version| {
        projector.project(tree, delta, true);
        projector.layout.commit_stage();
        projector.text.commit_stage();
        projector.access.commit(version, true).unwrap()
    };
    project(&tree, &tree.initial_delta(), 1);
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
    assert_eq!(project(&tree, &delta, 2).focus, node_identity(transient));

    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(transient), Retirement::Destroy);
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    project(&tree, &delta, 3);
    publication.coalesce_for_submission(tree.id(), 3);
    let commits = publication.take_platform_commits();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].version, 3);
    assert_eq!(commits[0].update.as_ref(), &publication.snapshot_full().unwrap());
    assert_ne!(commits[0].update.focus, node_identity(transient));
    assert!(commits[0].update.nodes.iter().all(|(id, _)| *id != node_identity(transient)));
}
