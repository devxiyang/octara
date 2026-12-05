use super::*;
use crate::model::paint::PaintProgram;
use crate::tree::delta::RetiredNode;
use crate::tree::tables::CustomPaintBinding;
use crate::tree::{RuntimeOp, ScrollUpdate};

fn tree() -> Tree {
    Tree::new(TreeId::new([3, 7], 1), Default::default())
}

#[test]
fn reusable_batches_keep_storage_and_invalidate_pending_handles_on_commit() {
    let mut tree = tree();
    let mut batch = tree.transaction();
    let root = tree.node_ref(tree.root());
    let first = batch.create(NodeSpec::new(NodeContent::Box));
    batch.place(root, 0, first);
    let spec_storage = batch.0.specs.as_ptr();
    let operation_storage = batch.0.ops.as_ptr();
    let mut delta = TreeDelta::default();

    let receipt = tree.apply_builder(&mut batch, &mut delta).unwrap();
    assert_eq!(delta.created, vec![receipt.node(first).unwrap()]);
    let second = batch.create(NodeSpec::new(NodeContent::Box));
    batch.place(root, 1, second);
    assert_eq!(batch.0.specs.as_ptr(), spec_storage);
    assert_eq!(batch.0.ops.as_ptr(), operation_storage);

    let receipt = tree.apply_builder(&mut batch, &mut delta).unwrap();
    assert_eq!(receipt.node(first), None);
    assert_eq!(delta.created, vec![receipt.node(second).unwrap()]);
    assert_eq!(receipt.revision, TreeRev(2));
    assert!(batch.is_empty());
}

#[test]
fn a_scroll_motion_sample_preserves_a_pending_request_until_resolution() {
    use crate::model::scroll::{ScrollActivity, ScrollPolicy, ScrollState};
    use crate::model::style::StyleProp;

    let mut tree = tree();
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(
        port,
        NodeChange::Style(Box::new(AuthoredStyle {
            base: smallvec::smallvec![StyleProp::scroll_policy(ScrollPolicy::default())],
            ..Default::default()
        })),
    );
    tx.place(tree.node_ref(tree.root()), 0, port);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let node = receipt.node(port).unwrap();
    let update = |update| RuntimeOp::UpdateScroll { node, update };

    let initial = Vec2::new(2.0, 3.0);
    let target = Vec2::new(100.0, 200.0);
    tree.apply_runtime(update(ScrollUpdate::Resolve { offset: initial, clamped: true }));
    let request = tree.apply_runtime(update(ScrollUpdate::Request { target }));
    assert!(request.geometry_demands.contains(&crate::tree::GeometryDemand::Scrollport(node)));
    let slot = tree.scroll(node).unwrap();
    assert_eq!(slot.offset, initial);
    let pending = slot.requested.unwrap();
    assert_eq!(pending.1, target);

    let state = ScrollState {
        offset: Vec2::new(0.0, 5.0),
        overscroll: Vec2::new(-1.0, 2.0),
        velocity: Vec2::new(10.0, 20.0),
        activity: ScrollActivity::Momentum,
    };
    tree.apply_runtime(update(ScrollUpdate::Motion { state, track: None }));
    let slot = tree.scroll(node).unwrap();
    assert_eq!(slot.requested, Some(pending));
    assert_eq!(slot.state(), state);
    assert!(slot.clamped);

    tree.apply_runtime(update(ScrollUpdate::Resolve { offset: target, clamped: false }));
    let slot = tree.scroll(node).unwrap();
    assert!(slot.requested.is_none());
    assert_eq!(slot.state(), ScrollState { offset: target, ..state });
    assert!(!slot.clamped);
}

#[test]
fn virtual_slots_rebase_motion_and_keep_detached_subtrees_until_eviction() {
    use crate::model::geometry::{Point, Size};
    use crate::model::scroll::{ActiveScrollTrack, ScrollActivity, ScrollState, ScrollTrack};
    use crate::model::style::{Overflow, StyleProp};
    use crate::model::telemetry::VirtualSlotResidency;

    let mut tree = tree();
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    let row = tx.create(NodeSpec::new(NodeContent::Box));
    let text = tx.create(NodeSpec::new(NodeContent::Text("retained".into())));
    tx.change(
        port,
        NodeChange::Style(Box::new(AuthoredStyle {
            base: smallvec::smallvec![StyleProp::OverflowX(Overflow::Scroll), StyleProp::OverflowY(Overflow::Scroll)],
            ..Default::default()
        })),
    );
    tx.change(port, NodeChange::VirtualExtent(Some(VirtualExtent { content_size: Size::new(800.0, 600.0) })));
    tx.change(
        row,
        NodeChange::Style(Box::new(AuthoredStyle {
            base: smallvec::smallvec![StyleProp::OverflowY(Overflow::Scroll)],
            ..Default::default()
        })),
    );
    tx.change(row, NodeChange::VirtualExtent(Some(VirtualExtent { content_size: Size::new(0.0, 1000.0) })));
    tx.change(row, NodeChange::SlotOrigin(Some(SlotOrigin(Point::new(30.0, 40.0)))));
    tx.change(text, NodeChange::SlotOrigin(Some(SlotOrigin(Point::new(5.0, 10.0)))));
    tx.change(text, NodeChange::TestId(Some("virtual-content".into())));
    tx.place(tree.node_ref(tree.root()), 0, port);
    tx.place(port, 0, row);
    tx.place(row, 0, text);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let [port, row, text] = [port, row, text].map(|node| receipt.node(node).unwrap());
    assert_eq!(tree.virtual_slot_residency(), VirtualSlotResidency { active: 2, parked: 0 });

    let offset = Vec2::new(30.0, 40.0);
    let velocity = Vec2::new(0.0, 40.0);
    let track = ScrollTrack::Decay { origin: offset, velocity, start_s: 2.0, rate_per_ms: 0.998 };
    tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: port,
        update: ScrollUpdate::Motion {
            state: ScrollState { offset, velocity, activity: ScrollActivity::Momentum, ..ScrollState::default() },
            track: Some(ActiveScrollTrack { track, horizon_time: 4.0 }),
        },
    });
    let mut tx = tree.transaction();
    tx.change(tree.node_ref(row), NodeChange::SlotOrigin(Some(SlotOrigin(Point::new(25.0, 70.0)))));
    tx.change(tree.node_ref(port), NodeChange::VirtualExtent(Some(VirtualExtent { content_size: Size::new(795.0, 630.0) })));
    tx.adjust_virtual_scroll(tree.node_ref(port), Vec2::new(-5.0, 30.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    assert!(delta.layout_dirty.is_empty() && delta.paint_dirty.is_empty());
    assert!(delta.virtual_extents.contains(&port) && delta.virtual_origins.contains(&row) && delta.scroll_dirty.contains(&port));
    let slot = tree.scroll(port).unwrap();
    assert_eq!(slot.offset, Vec2::new(25.0, 70.0));
    assert_eq!(slot.track.unwrap().track.sample(2.0), (slot.offset, velocity));

    let mut tx = tree.transaction();
    tx.park(tree.node_ref(row));
    tx.place(tree.node_ref(row), 0, tree.node_ref(port));
    assert!(matches!(tree.apply(tx.finish()).unwrap_err().reason, TreeError::Cycle(_)));
    assert!(tree.is_live(row) && tree.validate_integrity().is_ok());

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(port), NodeChange::Flags(NodeFlags::SENSITIVE));
    tx.park(tree.node_ref(row));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    assert!(delta.retired.is_empty() && delta.topology_dirty.contains(&port));
    assert!(tree.is_parked(row) && tree.is_parked(text) && !tree.is_live(text));
    assert!(tree.is_semantically_sensitive(row) && tree.is_semantically_sensitive(text));
    assert_eq!(tree.parked_children(port), &[row]);
    assert_eq!(tree.virtual_slot_residency(), VirtualSlotResidency { active: 0, parked: 2 });
    assert_eq!(tree.slot_origin(row), None);
    assert!(tree.test_ids("virtual-content").is_empty());
    assert!(tree.validate_integrity().is_ok());

    let mut tx = tree.transaction();
    tx.adjust_virtual_scroll(tree.node_ref(row), Vec2::new(0.0, 55.0));
    tx.change(
        tree.node_ref(text),
        NodeChange::RichText(Box::new(RichText {
            text: "retained link".into(),
            links: vec![LinkSlot { range: 9..13, href: "https://example.com".into() }],
            ..Default::default()
        })),
    );
    tree.apply(tx.finish()).unwrap();
    let link = tree.children(text)[0];
    assert!(tree.is_parked(link) && tree.validate_integrity().is_ok());
    assert_eq!(tree.scroll(row).unwrap().offset.y, 55.0);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(row), NodeChange::SlotOrigin(Some(SlotOrigin(Point::new(25.0, 70.0)))));
    tx.place(tree.node_ref(port), 0, tree.node_ref(row));
    tree.apply(tx.finish()).unwrap();
    assert!(tree.is_live(row) && tree.is_live(text) && tree.is_live(link) && !tree.is_parked(row));
    assert_eq!(tree.test_ids("virtual-content"), &[text]);
    assert!(tree.parked_children(port).is_empty());
    assert_eq!(tree.virtual_slot_residency(), VirtualSlotResidency { active: 2, parked: 0 });

    let mut tx = tree.transaction();
    tx.park(tree.node_ref(row));
    tree.apply(tx.finish()).unwrap();
    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(port), Retirement::Destroy);
    tree.apply(tx.finish()).unwrap();
    assert!([port, row, text, link].iter().all(|&node| tree.node(node).is_none()));
    assert_eq!(tree.virtual_slot_residency(), VirtualSlotResidency::default());
    assert!(tree.validate_integrity().is_ok());
}

#[test]
fn retirement_queries_share_ancestry_and_invalidate_reparented_paths() {
    use std::cell::Cell;

    let tree = tree();
    let mut tx = tree.transaction();
    let nodes: Vec<NodeRef> = (0..512).map(|_| tx.create(NodeSpec::new(NodeContent::Box)).into()).collect();
    let indices: FxHashMap<_, _> = nodes.iter().copied().enumerate().map(|(i, node)| (node, i)).collect();
    let visits = Cell::new(0);
    let portal = Cell::new(true);
    let parents = |node| {
        visits.set(visits.get() + 1);
        let index = indices[&node];
        let parent = index.checked_sub(1).map(|prior| nodes[prior]);
        [if index == 1 { portal.get().then_some(nodes[0]) } else { None }, parent.filter(|_| index != 1)]
    };
    let retired = |node| node == nodes[0];
    let mut cache = RetirementCache::default();
    for &node in nodes.iter().rev() {
        assert_eq!(cache.find(node, retired, parents), Some(nodes[0]));
    }
    assert!(visits.get() < 520);
    portal.set(false);
    cache.changed_ancestry(nodes[1]);
    assert_eq!(cache.find(nodes[511], retired, parents), None);
}

#[test]
fn preflight_rejects_cycle_and_preserves_revision_and_indices() {
    let mut tree = tree();
    let root = tree.node_ref(tree.root());
    let mut mount = tree.transaction();
    let parent = mount.create(NodeSpec::new(NodeContent::Box));
    let child = mount.create(NodeSpec::new(NodeContent::Box));
    mount.change(child, NodeChange::TestId(Some("child".into())));
    mount.place(root, 0, parent);
    mount.place(parent, 0, child);
    let (receipt, _) = tree.apply(mount.finish()).unwrap();
    let parent = receipt.node(parent).unwrap();
    let child = receipt.node(child).unwrap();

    let mut invalid = tree.transaction();
    invalid.change(tree.node_ref(child), NodeChange::TestId(Some("modified".into())));
    invalid.place(tree.node_ref(child), 0, tree.node_ref(parent));
    let error = tree.apply(invalid.finish()).unwrap_err();
    assert_eq!(error.reason, TreeError::Cycle(tree.node_ref(parent)));
    assert_eq!(tree.revision(), receipt.revision);
    assert_eq!(tree.test_ids("child"), &[child]);
    assert!(tree.test_ids("modified").is_empty());

    let mut rotate = tree.transaction();
    rotate.place(tree.node_ref(child), 0, tree.node_ref(parent));
    rotate.place(root, 0, tree.node_ref(child));
    tree.apply(rotate.finish()).unwrap();
    assert_eq!(tree.physical_parent(child), Some(tree.root()));
    assert_eq!(tree.physical_parent(parent), Some(child));
    assert_eq!(tree.test_ids("child"), &[child]);
}

#[test]
fn preflight_rejects_cycles_crossing_physical_and_portal_edges() {
    let mut tree = tree();
    let root = tree.node_ref(tree.root());
    let mut tx = tree.transaction();
    let parent = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    tx.place(root, 0, parent);
    tx.place(parent, 0, child);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let parent = tree.node_ref(receipt.node(parent).unwrap());
    let child = tree.node_ref(receipt.node(child).unwrap());
    let mount = |owner| NodeChange::Overlay(OverlaySpec { mount: Some((owner, 0)), ..Default::default() });

    let mut tx = tree.transaction();
    tx.change(parent, mount(child));
    tx.change(child, mount(root));
    assert!(matches!(tree.apply(tx.finish()).unwrap_err().reason, TreeError::Cycle(_)));
    assert_eq!(tree.revision(), receipt.revision);
    assert!(tree.validate_integrity().is_ok());

    // Moving the child makes these owner changes acyclic as a single transaction.
    let mut tx = tree.transaction();
    tx.change(parent, mount(child));
    tx.change(child, mount(root));
    tx.place(root, 1, child);
    tree.apply(tx.finish()).unwrap();
    assert!(tree.validate_integrity().is_ok());
}

#[test]
fn preflight_validates_edits_against_staged_utf8() {
    let mut tree = tree();
    let mut tx = tree.transaction();
    let node = tx.create(NodeSpec::new(NodeContent::Text("x".into())));
    tx.place(tree.node_ref(tree.root()), 0, node);
    tx.change(node, NodeChange::Text("中ab".into()));
    tx.change(node, NodeChange::SpliceText { range: 3..4, insert: "界".into() });
    tx.change(node, NodeChange::SpliceText { range: 4..5, insert: "".into() });
    let rejected = tree.apply(tx.finish()).unwrap_err();
    assert_eq!(rejected.reason, TreeError::InvalidTextEdit(node.into()));
    assert_eq!(rejected.tx.specs.len(), 1);
    assert_eq!(tree.revision(), TreeRev(0));
    assert_eq!(tree.children(tree.root()), &[tree.overlay_root()]);
}

#[test]
fn reentering_a_key_cancels_its_exit_and_returns_owned_assets() {
    let mut tree = tree();
    let root = tree.node_ref(tree.root());
    let row = RowKey::new(1, "file");
    let row_spec = || NodeSpec { row_key: Some(row.clone()), ..NodeSpec::new(NodeContent::Box) };
    let mut mount = tree.transaction();
    let old = mount.create(row_spec());
    let program = PaintProgram::new(17);
    let weak = program.downgrade();
    mount.change(
        old,
        NodeChange::Paint(Box::new(PaintSlot {
            custom: Some(CustomPaintBinding { program, input: Default::default(), mount: Default::default() }),
            transition: None,
        })),
    );
    mount.change(old, NodeChange::TestId(Some("old".into())));
    mount.place(root, 0, old);
    let (receipt, _) = tree.apply(mount.finish()).unwrap();
    let old = receipt.node(old).unwrap();

    let mut duplicate = tree.transaction();
    let second = duplicate.create(row_spec());
    duplicate.place(root, 0, second);
    assert_eq!(tree.apply(duplicate.finish()).unwrap_err().reason, TreeError::DuplicateRow(second.into()));

    let mut replace = tree.transaction();
    replace.retire(tree.node_ref(old), Retirement::Exit);
    let new = replace.create(row_spec());
    replace.place(root, 0, new);
    let (receipt, mut delta) = tree.apply(replace.finish()).unwrap();
    let new = receipt.node(new).unwrap();
    assert_eq!(delta.exit_reentries, [(old, new)]);
    assert!(matches!(delta.retired.as_slice(), [RetiredNode::Exiting { .. }, RetiredNode::Destroyed(retired)] if *retired == old));
    assert!(tree.pending_exit(old).is_none());
    assert_eq!(tree.row_child(tree.root(), &row), Some(new));
    assert!(tree.test_ids("old").is_empty());
    assert!(tree.node(old).is_none());
    assert!(weak.upgrade().is_some());
    drop(delta.take_retired_assets());
    assert!(weak.upgrade().is_none());
}

#[test]
fn preflight_rejects_anchor_cycles_and_orders_dependent_overlays() {
    let mut tree = tree();
    let root = tree.node_ref(tree.root());
    let overlays = tree.node_ref(tree.overlay_root());
    let mut tx = tree.transaction();
    let trigger = tx.create(NodeSpec::new(NodeContent::Box));
    let first = tx.create(NodeSpec::new(NodeContent::Box));
    let second = tx.create(NodeSpec::new(NodeContent::Box));
    tx.place(root, 0, trigger);
    tx.place(overlays, 0, second);
    tx.place(overlays, 1, first);
    tx.change(
        first,
        NodeChange::Overlay(OverlaySpec {
            target: Some((crate::model::overlay::AnchorTarget::Node(trigger.into()), Placement::BELOW)),
            ..Default::default()
        }),
    );
    tx.change(
        second,
        NodeChange::Overlay(OverlaySpec {
            target: Some((crate::model::overlay::AnchorTarget::Node(first.into()), Placement::BELOW)),
            ..Default::default()
        }),
    );
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let first = receipt.node(first).unwrap();
    let second = receipt.node(second).unwrap();
    assert_eq!(tree.anchored_nodes().collect::<Vec<_>>(), [first, second]);

    let mut cycle = tree.transaction();
    cycle.change(
        tree.node_ref(first),
        NodeChange::Overlay(OverlaySpec {
            target: Some((crate::model::overlay::AnchorTarget::Node(tree.node_ref(second)), Placement::BELOW)),
            ..Default::default()
        }),
    );
    assert!(matches!(tree.apply(cycle.finish()).unwrap_err().reason, TreeError::Cycle(_)));
    assert_eq!(tree.anchored_nodes().collect::<Vec<_>>(), [first, second]);
}
