use super::*;

#[test]
fn growing_editor_recomputes_layout_after_the_value_changes() {
    let mut tree = Tree::new(TreeId::new([3, 5], 4), Default::default());
    let mut delta = tree.initial_delta();
    let mut tx = tree.transaction();
    let mut editor = EditorSlot::new("one line");
    editor.multiline = true;
    editor.rows = (1, 3);
    let editor = tx.create(NodeSpec::new(NodeContent::TextInput(Box::new(editor))));
    tx.place(tree.node_ref(tree.root()), 0, editor);
    let (receipt, created) = tree.apply(tx.finish()).unwrap();
    delta.merge(created);
    let editor = receipt.node(editor).unwrap();
    let viewport = WindowViewport { size: Size::new(320.0, 300.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
    let mut layout = LayoutKernel::default();
    let mut text = TextEngine::new(false);
    layout.project_with_shaping(&tree, &delta, viewport.clone(), &mut text);
    let before = layout.work();
    let original_height = layout.bounds(editor).unwrap().h;
    let mut tx = tree.transaction();
    tx.change(tree.node_ref(editor), NodeChange::EditorValue("first\nsecond\nthird".into()));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    layout.project_with_shaping(&tree, &delta, viewport, &mut text);
    assert_eq!(layout.work().computes - before.computes, 1);
    assert_eq!(layout.bounds(editor).unwrap().h, original_height * 3.0);
}

#[test]
fn settles_safe_fit_scroll_feedback_and_destroyed_layout_nodes() {
    let mut tree = Tree::new(TreeId::new([3, 5], 1), Default::default());
    let mut delta = tree.initial_delta();
    let mut tx = TxBuilder::new(tree.id(), tree.revision());
    let anchor = tx.create(NodeSpec::new(NodeContent::Box));
    let overlay = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(anchor, style([StyleProp::Height(Length::Px(36.0))]));
    tx.change(overlay, style([StyleProp::Width(Length::Px(100.0)), StyleProp::Direction(FlexDirection::Column)]));
    tx.change(child, style([StyleProp::Height(Length::Px(150.0)), StyleProp::Shrink(0.0)]));
    tx.change(
        overlay,
        NodeChange::Overlay(OverlaySpec { target: Some((AnchorTarget::Node(anchor.into()), Placement::BELOW)), ..Default::default() }),
    );
    tx.place(tree.node_ref(tree.root()), 0, anchor);
    tx.place(tree.node_ref(tree.overlay_root()), 0, overlay);
    tx.place(overlay, 0, child);
    let (receipt, transaction_delta) = tree.apply(tx.finish()).unwrap();
    delta.merge(transaction_delta);
    let overlay = receipt.node(overlay).unwrap();
    let child = receipt.node(child).unwrap();
    let viewport = WindowViewport {
        size: Size::new(180.0, 140.0),
        scale: 1.0,
        safe_area: Some(Rect::new(12.0, 16.0, 144.0, 112.0)),
        keyboard_inset: 0.0,
        ..Default::default()
    };
    let mut layout = LayoutKernel::default();
    let mut text = TextEngine::new(false);
    let updates = layout.project_with_shaping(&tree, &delta, viewport.clone(), &mut text);
    assert_eq!(layout.bounds(overlay), Some(Rect::new(20.0, 40.0, 100.0, 80.0)));
    assert_eq!(layout.scroll_range(overlay).expect("fitted overlay scrollport").max.y, 70.0);
    let mut delta = TreeDelta::default();
    for update in updates {
        delta.merge(tree.apply_runtime(update));
    }
    delta.merge(
        tree.apply_runtime(RuntimeOp::UpdateScroll { node: overlay, update: ScrollUpdate::Request { target: Vec2::new(0.0, 500.0) } }),
    );
    let updates = layout.project_with_shaping(&tree, &delta, viewport.clone(), &mut text);
    assert!(updates.iter().any(|update| matches!(
        update,
        RuntimeOp::UpdateScroll { node, update: ScrollUpdate::Resolve { offset, clamped: true } } if *node == overlay && offset.y == 70.0
    )));
    assert_eq!(layout.bounds(child).unwrap().y, -30.0);
    let mut tx = TxBuilder::new(tree.id(), tree.revision());
    tx.retire(tree.node_ref(child), Retirement::Destroy);
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    layout.project_with_shaping(&tree, &delta, viewport, &mut text);
    assert!(layout.bounds(child).is_none());
    assert_eq!(layout.scroll_range(overlay).expect("overlay scrollport").max.y, 0.0);
}

#[test]
fn unanchored_portal_geometry_follows_the_display_of_its_owner() {
    let mut tree = Tree::new(TreeId::new([3, 5], 6), Default::default());
    let mut delta = tree.initial_delta();
    let mut tx = tree.transaction();
    let page = tx.create(NodeSpec::new(NodeContent::Box));
    let portal = tx.create(NodeSpec::new(NodeContent::Box));
    tx.place(tree.node_ref(tree.root()), 0, page);
    tx.place(tree.node_ref(tree.overlay_root()), 0, portal);
    tx.change(portal, NodeChange::Overlay(OverlaySpec { mount: Some((page.into(), 1)), ..Default::default() }));
    tx.change(portal, style([StyleProp::Width(Length::Px(50.0)), StyleProp::Height(Length::Px(40.0))]));
    let (receipt, created) = tree.apply(tx.finish()).unwrap();
    delta.merge(created);
    let page = receipt.node(page).unwrap();
    let portal = receipt.node(portal).unwrap();
    let viewport = WindowViewport { size: Size::new(320.0, 300.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
    let mut layout = LayoutKernel::default();
    let mut text = TextEngine::new(false);
    layout.project_with_shaping(&tree, &delta, viewport.clone(), &mut text);
    let bounds = layout.bounds(portal).expect("visible portal bounds");
    for (display, expected) in [(Display::None, None), (Display::Flex, Some(bounds))] {
        let mut tx = tree.transaction();
        tx.change(tree.node_ref(page), style([StyleProp::Display(display)]));
        let (_, delta) = tree.apply(tx.finish()).unwrap();
        layout.project_with_shaping(&tree, &delta, viewport.clone(), &mut text);
        assert_eq!(layout.bounds(portal), expected);
    }
}

#[test]
fn a_newly_escaping_absolute_child_escalates_local_layout() {
    let mut tree = Tree::new(TreeId::new([3, 5], 13), Default::default());
    let mut tx = tree.transaction();
    let space = tx.create(NodeSpec::new(NodeContent::Box));
    let boundary = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(space, style([StyleProp::Height(Length::Px(30.0)), StyleProp::Shrink(0.0)]));
    tx.change(
        boundary,
        style([
            StyleProp::Width(Length::Px(100.0)),
            StyleProp::Height(Length::Px(40.0)),
            StyleProp::OverflowX(Overflow::Clip),
            StyleProp::OverflowY(Overflow::Clip),
        ]),
    );
    tx.change(child, style([StyleProp::Width(Length::Px(10.0)), StyleProp::Height(Length::Px(10.0))]));
    tx.place(tree.node_ref(tree.root()), 0, space);
    tx.place(tree.node_ref(tree.root()), 1, boundary);
    tx.place(boundary, 0, child);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let child = receipt.node(child).unwrap();
    let viewport = WindowViewport { size: Size::new(320.0, 240.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
    let mut layout = LayoutKernel::default();
    let mut text = TextEngine::new(false);
    layout.project_with_shaping(&tree, &delta, viewport.clone(), &mut text);
    layout.commit_stage();
    assert_eq!(layout.bounds(child), Some(Rect::new(0.0, 30.0, 10.0, 10.0)));

    let before = layout.work();
    let mut tx = tree.transaction();
    tx.change(
        tree.node_ref(child),
        style([
            StyleProp::Position(Position::Absolute),
            StyleProp::Left(Length::Px(70.0)),
            StyleProp::Top(Length::Px(90.0)),
            StyleProp::Width(Length::Px(10.0)),
            StyleProp::Height(Length::Px(10.0)),
        ]),
    );
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    layout.project_with_shaping(&tree, &delta, viewport, &mut text);
    assert_eq!(layout.work().boundaries_hit - before.boundaries_hit, 1);
    assert_eq!(layout.work().escalations - before.escalations, 1);
    assert_eq!(layout.geometry(child).unwrap().rect, Rect::new(70.0, 60.0, 10.0, 10.0));
    assert_eq!(layout.bounds(child), Some(Rect::new(70.0, 90.0, 10.0, 10.0)));
}

#[test]
fn strict_containment_sizes_as_empty_and_lays_out_fixed_descendants_locally() {
    let mut tree = Tree::new(TreeId::new([3, 5], 14), Default::default());
    let mut tx = tree.transaction();
    let space = tx.create(NodeSpec::new(NodeContent::Box));
    let boundary = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(space, style([StyleProp::Height(Length::Px(30.0)), StyleProp::Shrink(0.0)]));
    tx.change(boundary, style([StyleProp::Contain(Contain::STRICT)]));
    tx.place(tree.node_ref(tree.root()), 0, space);
    tx.place(tree.node_ref(tree.root()), 1, boundary);
    tx.place(boundary, 0, child);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let boundary = receipt.node(boundary).unwrap();
    let child = receipt.node(child).unwrap();
    let viewport = WindowViewport { size: Size::new(320.0, 240.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
    let mut layout = LayoutKernel::default();
    let mut text = TextEngine::new(false);
    layout.project_with_shaping(&tree, &delta, viewport.clone(), &mut text);
    layout.commit_stage();
    assert_eq!(layout.bounds(boundary), Some(Rect::new(0.0, 30.0, 320.0, 0.0)));

    let before = layout.work();
    let mut tx = tree.transaction();
    tx.change(
        tree.node_ref(child),
        style([
            StyleProp::Position(Position::Fixed),
            StyleProp::Left(Length::Px(10.0)),
            StyleProp::Top(Length::Px(20.0)),
            StyleProp::Width(Length::Px(60.0)),
            StyleProp::Height(Length::Px(80.0)),
        ]),
    );
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    layout.project_with_shaping(&tree, &delta, viewport, &mut text);
    assert_eq!(layout.work().computes - before.computes, 1);
    assert_eq!(layout.work().boundaries_hit - before.boundaries_hit, 1);
    assert_eq!(layout.work().escalations, before.escalations);
    assert_eq!(layout.bounds(boundary), Some(Rect::new(0.0, 30.0, 320.0, 0.0)));
    assert_eq!(layout.bounds(child), Some(Rect::new(10.0, 50.0, 60.0, 80.0)));
    assert!(layout.clip(child).unwrap().is_empty());
}

#[test]
fn reparented_cached_leaf_changes_world_bounds_without_local_deformation() {
    let mut tree = Tree::new(TreeId::new([3, 5], 15), Default::default());
    let mut tx = tree.transaction();
    let first = tx.create(NodeSpec::new(NodeContent::Box));
    let second = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    for (index, parent) in [first, second].into_iter().enumerate() {
        tx.change(parent, style([StyleProp::Height(Length::Px(30.0)), StyleProp::Shrink(0.0)]));
        tx.place(tree.node_ref(tree.root()), index, parent);
    }
    tx.change(child, style([StyleProp::Width(Length::Px(10.0)), StyleProp::Height(Length::Px(10.0))]));
    tx.place(first, 0, child);
    let (receipt, _) = tree.apply(tx.finish()).unwrap();
    let [second, child] = [second, child].map(|node| receipt.node(node).unwrap());
    let viewport = WindowViewport { size: Size::new(320.0, 240.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
    let mut layout = LayoutKernel::default();
    let mut text = TextEngine::new(false);
    layout.project_with_shaping(&tree, &TreeDelta::default(), viewport.clone(), &mut text);
    layout.commit_stage();
    assert_eq!(layout.bounds(child), Some(Rect::new(0.0, 0.0, 10.0, 10.0)));

    let mut tx = tree.transaction();
    tx.place(tree.node_ref(second), 0, tree.node_ref(child));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    layout.project_with_shaping(&tree, &delta, viewport, &mut text);
    assert_eq!(layout.bounds(child), Some(Rect::new(0.0, 30.0, 10.0, 10.0)));
    assert!(layout.changed().contains(&child));
    assert!(!layout.local_changed().contains(&child));
}

#[test]
fn a_flex_items_parent_probes_can_escalate_local_layout() {
    let mut tree = Tree::new(TreeId::new([3, 5], 16), Default::default());
    let mut tx = tree.transaction();
    let row = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    let child_height = |height| style([StyleProp::Height(Length::Px(height))]);
    tx.change(
        row,
        style([
            StyleProp::Direction(FlexDirection::Column),
            StyleProp::OverflowX(Overflow::Hidden),
            StyleProp::OverflowY(Overflow::Hidden),
        ]),
    );
    tx.change(child, child_height(20.0));
    tx.place(tree.node_ref(tree.root()), 0, row);
    tx.place(row, 0, child);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let [row, child] = [row, child].map(|node| receipt.node(node).unwrap());
    let viewport = WindowViewport { size: Size::new(320.0, 240.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
    let mut layout = LayoutKernel::default();
    let mut text = TextEngine::new(false);
    layout.project_with_shaping(&tree, &delta, viewport.clone(), &mut text);
    layout.commit_stage();
    assert_eq!(layout.bounds(row).unwrap().h, 20.0);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(child), child_height(36.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    layout.project_with_shaping(&tree, &delta, viewport, &mut text);
    assert_eq!(layout.bounds(row).unwrap().h, 36.0);
}

#[test]
fn empty_and_size_contained_grids_keep_explicit_track_gaps() {
    let mut tree = Tree::new(TreeId::new([3, 5], 17), Default::default());
    let mut tx = tree.transaction();
    let empty = tx.create(NodeSpec::new(NodeContent::Box));
    let contained = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    let grid = [StyleProp::Display(Display::Grid), StyleProp::GridRows(2), StyleProp::GapY(Length::Px(12.0)), StyleProp::Shrink(0.0)];
    tx.change(empty, style(grid.clone()));
    tx.change(contained, style(grid.into_iter().chain([StyleProp::Contain(Contain::STRICT)])));
    tx.change(child, style([StyleProp::Width(Length::Px(40.0)), StyleProp::Height(Length::Px(80.0))]));
    tx.place(tree.node_ref(tree.root()), 0, empty);
    tx.place(tree.node_ref(tree.root()), 1, contained);
    tx.place(contained, 0, child);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let [empty, contained, child] = [empty, contained, child].map(|node| receipt.node(node).unwrap());
    let viewport = WindowViewport { size: Size::new(320.0, 240.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
    let mut layout = LayoutKernel::default();
    let mut text = TextEngine::new(false);
    layout.project_with_shaping(&tree, &delta, viewport, &mut text);
    assert_eq!(layout.bounds(empty), Some(Rect::new(0.0, 0.0, 320.0, 12.0)));
    assert_eq!(layout.bounds(contained), Some(Rect::new(0.0, 12.0, 320.0, 12.0)));
    assert_eq!(layout.bounds(child), Some(Rect::new(0.0, 12.0, 40.0, 80.0)));
}

#[test]
fn parent_probes_detect_an_intrinsic_width_change_with_stable_oof_overflow() {
    let mut tree = Tree::new(TreeId::new([3, 5], 18), Default::default());
    let mut tx = tree.transaction();
    let parent = tx.create(NodeSpec::new(NodeContent::Box));
    let boundary = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    let absolute = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(parent, style([StyleProp::Width(Length::Px(500.0)), StyleProp::Height(Length::Px(80.0))]));
    tx.change(
        boundary,
        style([
            StyleProp::Height(Length::Px(40.0)),
            StyleProp::Position(Position::Relative),
            StyleProp::OverflowX(Overflow::Clip),
            StyleProp::OverflowY(Overflow::Clip),
        ]),
    );
    let child_width = |width| style([StyleProp::Width(Length::Px(width)), StyleProp::Shrink(0.0)]);
    tx.change(child, child_width(100.0));
    tx.change(
        absolute,
        style([
            StyleProp::Position(Position::Absolute),
            StyleProp::Left(Length::Px(300.0)),
            StyleProp::Width(Length::Px(10.0)),
            StyleProp::Height(Length::Px(10.0)),
        ]),
    );
    tx.place(tree.node_ref(tree.root()), 0, parent);
    tx.place(parent, 0, boundary);
    tx.place(boundary, 0, child);
    tx.place(boundary, 1, absolute);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let [boundary, child, absolute] = [boundary, child, absolute].map(|node| receipt.node(node).unwrap());
    let viewport = WindowViewport { size: Size::new(640.0, 240.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
    let mut layout = LayoutKernel::default();
    let mut text = TextEngine::new(false);
    layout.project_with_shaping(&tree, &delta, viewport.clone(), &mut text);
    layout.commit_stage();
    assert_eq!(layout.bounds(boundary).unwrap().w, 100.0);
    let prior_rect = layout.layout_overflow(boundary);
    let before = layout.work();

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(child), child_width(50.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    layout.project_with_shaping(&tree, &delta, viewport, &mut text);
    assert_eq!(layout.work().escalations - before.escalations, 1);
    assert_eq!(layout.bounds(boundary).unwrap().w, 50.0);
    assert_eq!(layout.bounds(absolute).unwrap().x, 300.0);
    assert_eq!(layout.layout_overflow(boundary), prior_rect);
}
