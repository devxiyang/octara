//! Incremental paint updates on the presentation clock and after rollback.

use super::*;

#[test]
fn translation_only_leaf_animation_reuses_its_spatial_content() {
    let mut tree = tree();
    let mut initial = tree.initial_delta();
    let mut tx = tree.transaction();
    let tile = tx.create(NodeSpec::new(NodeContent::Box));
    let placed = |y| {
        style([
            StyleProp::Position(Position::Absolute),
            StyleProp::Top(Length::Px(y)),
            StyleProp::Width(Length::Px(12.0)),
            StyleProp::Height(Length::Px(12.0)),
            StyleProp::motion(Motion { layout: Curve::Fade(1.0), ..Motion::NONE }),
            fill(),
        ])
    };
    tx.change(tile, placed(5.0));
    tx.place(tree.node_ref(tree.root()), 0, tile);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    initial.merge(delta);
    let tile = receipt.node(tile).unwrap();
    let mut engine = NativeEngine::new(NativeEngineConfig { check_paint_cache: true, ..Default::default() });
    let publication = engine.publication();
    engine.project(&tree, &initial, viewport(), 0.0).unwrap();
    engine.commit();
    let mut tx = tree.transaction();
    tx.change(tree.node_ref(tile), placed(21.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.25).unwrap();
    engine.commit();
    let scene = publication.latest().unwrap().scene.clone().unwrap();
    let first = scene.sample(0.25);
    let moving = scene.sample(0.75);
    let settled = scene.sample(1.5);
    assert!(!first.chunks.is_empty());
    assert!(Arc::ptr_eq(&first.chunks, &moving.chunks));
    assert!(Arc::ptr_eq(&first.chunks, &settled.chunks));

    let position = |draw: &octara_model::paint::FrameScene| {
        draw.placed_items_at(2.0)
            .find_map(|item| match item.resolve().as_ref() {
                Item::Quad(quad) if quad.source == tile => Some((item.spatial_id, quad.rect.y)),
                _ => None,
            })
            .unwrap()
    };
    let (spatial_id, start_y) = position(&first);
    assert_ne!(spatial_id, Default::default());
    assert_eq!(start_y, 5.0);
    assert_eq!(position(&moving), (spatial_id, 13.0));
    assert_eq!(position(&settled), (spatial_id, 21.0));
}

#[test]
fn mutable_images_refresh_without_tree_deltas_and_frozen_draws_keep_their_pixels() {
    let mut tree = tree();
    let mut initial = tree.initial_delta();
    let image = Image::rgba(1, 1, [255, 0, 0, 255]);
    let mut tx = tree.transaction();
    let node = tx.create(NodeSpec::new(NodeContent::Image { image: image.clone(), fit: ObjectFit::default() }));
    tx.change(node, style([StyleProp::Width(Length::Px(16.0)), StyleProp::Height(Length::Px(16.0))]));
    tx.place(tree.node_ref(tree.root()), 0, node);
    initial.merge(tree.apply(tx.finish()).unwrap().1);
    let mut engine = NativeEngine::new(NativeEngineConfig { check_paint_cache: true, ..Default::default() });
    engine.project(&tree, &initial, viewport(), 0.0).unwrap();
    let first = engine.commit().draw.unwrap();
    let built = engine.drawings_compiled();
    image.set(1, 1, [0, 255, 0, 255]);
    engine.project(&tree, &TreeDelta::default(), viewport(), 0.1).unwrap();
    let second = engine.commit().draw.unwrap();
    let version = |items: Vec<Item>| {
        items.into_iter().find_map(|item| match item {
            Item::Image(image) => Some(image.image.frame().version),
            _ => None,
        })
    };
    assert_eq!(version(first.items()), Some(0));
    assert_eq!(version(second.items()), Some(1));
    assert_eq!(engine.drawings_compiled(), built + 1);
}

#[test]
fn rollback_restores_motion_targets_and_exit_completion() {
    let mut tree = tree();
    let mut initial = tree.initial_delta();
    let animated = |opacity| {
        style([
            StyleProp::Height(Length::Px(16.0)),
            StyleProp::motion(Motion { opacity: Curve::Fade(0.2), ..Motion::NONE }),
            StyleProp::Opacity(opacity),
            fill(),
        ])
    };
    let mut tx = tree.transaction();
    let node = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(node, animated(1.0));
    tx.place(tree.node_ref(tree.root()), 0, node);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    initial.merge(delta);
    let node = receipt.node(node).unwrap();
    let mut engine = NativeEngine::new(NativeEngineConfig { check_paint_cache: true, ..Default::default() });
    let publication = engine.publication();
    engine.project(&tree, &initial, viewport(), 0.0).unwrap();
    engine.commit();

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(node), animated(0.2));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.1).unwrap();
    engine.rollback();
    engine.project(&tree, &delta, viewport(), 0.4).unwrap();
    engine.commit();
    let scene = publication.latest().unwrap().scene.clone().expect("retry starts the published element's fade");
    let opacity = scene.sample(0.5).items().into_iter().find_map(|item| match item {
        Item::PushLayer { source, opacity } if source == node => Some(opacity),
        _ => None,
    });
    assert!((opacity.unwrap() - 0.6).abs() < 0.001);

    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(node), Retirement::VisibleExit);
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    let ticket = tree.pending_exit(node).unwrap();
    engine.project(&tree, &delta, viewport(), 0.7).unwrap();
    engine.rollback();
    let retry = engine.project(&tree, &delta, viewport(), 1.0).unwrap();
    assert!(retry.replies.is_empty());
    assert!(engine.commit().draw.unwrap().quads().any(|quad| quad.source == node));

    let settled = publication.latest().unwrap();
    for _ in 0..2 {
        let complete = engine.project(&tree, &TreeDelta::default(), viewport(), 1.3).unwrap();
        assert_eq!(complete.replies, [HostReply::ExitFinished(ticket)]);
        engine.rollback();
        assert!(Arc::ptr_eq(&publication.latest().unwrap(), &settled));
    }
}
