#![cfg(feature = "paint")]

use octara_core::model::geometry::{Point, Size, Vec2, WindowViewport};
use octara_core::model::identity::{NodeId, TreeId};
use octara_core::model::style::{Overflow, Position, Radius, StyleProp, Transform3D};
use octara_core::model::telemetry::FrameBackend;
use octara_core::runtime::HostEngine;
use octara_core::tree::tables::AuthoredStyle;
use octara_core::tree::{NodeChange, NodeContent, NodeSpec, RuntimeOp, ScrollUpdate, Tree};
use octara_pipeline::{NativeEngine, NativeEngineConfig};
use std::time::Duration;

fn style(props: impl IntoIterator<Item = StyleProp>) -> NodeChange {
    NodeChange::Style(Box::new(AuthoredStyle { base: props.into_iter().collect(), ..Default::default() }))
}

fn box_at(x: i32, y: i32, size: i32) -> [StyleProp; 5] {
    use StyleProp::*;
    [Position(octara_core::model::style::Position::Absolute), Left(x.into()), Top(y.into()), Width(size.into()), Height(size.into())]
}

fn viewport() -> WindowViewport {
    WindowViewport { size: Size::new(320.0, 240.0), scale: 1.0, ..Default::default() }
}

fn hit(engine: &NativeEngine, tree: &Tree, x: f32, y: f32) -> Option<NodeId> {
    engine.hit_test(tree, Point::new(x, y)).and_then(|target| target.hit.node())
}

#[test]
fn media_samples_first_native_projection_at_its_own_timestamp() {
    use octara_core::model::geometry::Rect;
    use octara_core::model::image::{ImageSource, ObjectFit};
    use octara_core::model::scroll::{ActiveScrollTrack, ScrollActivity, ScrollState, ScrollTrack};

    let mut tree = Tree::new(TreeId::new([7, 29], 4), Default::default());
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(
        port,
        style([
            StyleProp::Position(Position::Relative),
            StyleProp::Width(100.into()),
            StyleProp::Height(100.into()),
            StyleProp::OverflowY(Overflow::Scroll),
        ]),
    );
    tx.place(tree.node_ref(tree.root()), 0, port);
    let image = tx.create(NodeSpec::new(NodeContent::ImageSource {
        source: ImageSource::Uri("https://images.test/example.png".into()),
        fit: ObjectFit::Contain,
    }));
    tx.change(image, style(box_at(25, 135, 30)));
    tx.place(port, 0, image);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let port = receipt.node(port).unwrap();
    let image = receipt.node(image).unwrap();
    let track = ScrollTrack::Decay { origin: Vec2::default(), velocity: Vec2::new(0.0, 100.0), rate_per_ms: 0.998, start_s: 0.0 };
    delta.merge(tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: port,
        update: ScrollUpdate::Motion {
            state: ScrollState { activity: ScrollActivity::Momentum, ..Default::default() },
            track: Some(ActiveScrollTrack { track, horizon_time: 1.0 }),
        },
    }));
    let mut engine = NativeEngine::new(NativeEngineConfig::default()).with_telemetry_backend(FrameBackend::NativeMetal);
    let at = Duration::from_millis(200);
    engine.set_interaction_time(Duration::ZERO);
    engine.project(&tree, &delta, viewport(), at.as_secs_f64()).unwrap();

    assert!(engine.latest().is_none());
    assert_eq!(engine.interaction_bounds(&tree, image), None);
    let scroll = track.sample(at.as_secs_f64()).0.y.round();
    assert!(scroll > 0.0);
    assert_eq!(engine.media_bounds(&tree, image, None, at), Some(Rect::new(25.0, 135.0 - scroll, 30.0, 30.0)));
    engine.rollback();
    assert_eq!(engine.media_bounds(&tree, image, None, at), None);
}

#[test]
fn media_queries_replace_same_time_staged_geometry_and_restore_on_rollback() {
    use octara_core::model::geometry::Rect;
    use octara_core::model::image::{ImageSource, ObjectFit};
    use octara_core::tree::TreeDelta;

    let mut tree = Tree::new(TreeId::new([7, 29], 5), Default::default());
    let mut tx = tree.transaction();
    let image = tx.create(NodeSpec::new(NodeContent::ImageSource {
        source: ImageSource::Uri("https://images.test/example.png".into()),
        fit: ObjectFit::Contain,
    }));
    tx.change(
        image,
        style([
            StyleProp::Position(Position::Absolute),
            StyleProp::Right(10.into()),
            StyleProp::Top(15.into()),
            StyleProp::Width(30.into()),
            StyleProp::Height(30.into()),
        ]),
    );
    tx.place(tree.node_ref(tree.root()), 0, image);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let image = receipt.node(image).unwrap();
    let mut engine = NativeEngine::new(NativeEngineConfig::default()).with_telemetry_backend(FrameBackend::NativeMetal);
    engine.project(&tree, &delta, viewport(), 0.0).unwrap();
    engine.commit(&mut tree, viewport(), Duration::ZERO);

    let at = Duration::from_secs(1);
    let bounds = |x| Some(Rect::new(x, 15.0, 30.0, 30.0));
    for (width, x) in [(200.0, 160.0), (240.0, 200.0)] {
        let changed = WindowViewport { size: Size::new(width, 240.0), ..viewport() };
        engine.project(&tree, &TreeDelta::default(), changed, at.as_secs_f64()).unwrap();
        assert_eq!(engine.media_bounds(&tree, image, None, at), bounds(x));
    }
    engine.rollback();
    assert_eq!(engine.media_bounds(&tree, image, None, at), bounds(280.0));
    assert_eq!(engine.interaction_bounds(&tree, image), None);
}

#[test]
fn headless_hit_queries_follow_nested_transforms_before_publication() {
    let mut tree = Tree::new(TreeId::new([7, 29], 1), Default::default());
    let mut tx = tree.transaction();
    let parent = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    let translate = |x| StyleProp::transform_3d(Some(Transform3D::default().translate(x, 0.0, 0.0)));
    tx.change(parent, style(box_at(0, 0, 50).into_iter().chain([StyleProp::Position(Position::Relative), translate(100.0)])));
    tx.change(child, style(box_at(0, 0, 15).into_iter().chain([translate(10.0)])));
    tx.place(tree.node_ref(tree.root()), 0, parent);
    tx.place(parent, 0, child);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let [parent, child] = [parent, child].map(|node| receipt.node(node).unwrap());
    let root = tree.root();
    let mut engine = NativeEngine::new(NativeEngineConfig::default()).with_telemetry_backend(FrameBackend::DstHeadless);
    engine.project(&tree, &delta, viewport(), 0.0).unwrap();
    engine.commit(&mut tree, viewport(), Duration::ZERO);
    assert_eq!(hit(&engine, &tree, 2.0, 2.0), Some(root));
    assert_eq!(hit(&engine, &tree, 103.0, 2.0), Some(parent));
    assert_eq!(hit(&engine, &tree, 112.0, 2.0), Some(child));

    assert!(engine.submitted().is_none());
    let mut tx = tree.transaction();
    tx.change(
        tree.node_ref(parent),
        style(box_at(0, 0, 50).into_iter().chain([StyleProp::Position(Position::Relative), translate(200.0)])),
    );
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.1).unwrap();
    engine.commit(&mut tree, viewport(), Duration::from_millis(100));
    assert_eq!(hit(&engine, &tree, 112.0, 2.0), Some(root));
    assert_eq!(hit(&engine, &tree, 212.0, 2.0), Some(child));
    assert!(engine.submitted().is_none());
}

#[test]
fn overlay_hits_use_the_root_clip_and_rejected_geometry_stays_unpublished() {
    let mut tree = Tree::new(TreeId::new([7, 29], 2), Default::default());
    let mut tx = tree.transaction();
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(
        tree.node_ref(tree.root()),
        style([StyleProp::OverflowX(Overflow::Hidden), StyleProp::OverflowY(Overflow::Hidden), StyleProp::RadiusTopLeft(Radius::Px(50.0))]),
    );
    tx.change(child, style(box_at(0, 0, 80)));
    tx.place(tree.node_ref(tree.overlay_root()), 0, child);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let child = receipt.node(child).unwrap();
    let mut engine = NativeEngine::new(NativeEngineConfig::default()).with_telemetry_backend(FrameBackend::DstHeadless);
    engine.project(&tree, &delta, viewport(), 0.0).unwrap();
    assert!(tree.node_geometry(child).is_none());
    engine.commit(&mut tree, viewport(), Duration::ZERO);
    assert_eq!(hit(&engine, &tree, 2.0, 2.0), None);
    assert_eq!(hit(&engine, &tree, 35.0, 35.0), Some(child));

    let original = tree.node_geometry(child).copied();
    let mut tx = tree.transaction();
    tx.change(tree.node_ref(child), style(box_at(100, 0, 80)));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 1.0).unwrap();
    assert_eq!(tree.node_geometry(child).copied(), original);
    engine.rollback();
    assert_eq!(tree.node_geometry(child).copied(), original);
    assert_eq!(hit(&engine, &tree, 35.0, 35.0), Some(child));
    engine.project(&tree, &delta, viewport(), 2.0).unwrap();
    engine.commit(&mut tree, viewport(), Duration::from_secs(2));
    assert_ne!(tree.node_geometry(child).copied(), original);
    assert_eq!(hit(&engine, &tree, 135.0, 35.0), Some(child));
}

#[test]
fn accepted_geometry_tracks_scroll_and_preserves_the_unclipped_axis() {
    let mut tree = Tree::new(TreeId::new([7, 29], 3), Default::default());
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(port, style(box_at(0, 0, 40).into_iter().chain([StyleProp::OverflowY(Overflow::Scroll)])));
    tx.change(child, style(box_at(130, 60, 20)));
    tx.place(tree.node_ref(tree.root()), 0, port);
    tx.place(port, 0, child);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let [port, child] = [port, child].map(|node| receipt.node(node).unwrap());
    let mut engine = NativeEngine::new(NativeEngineConfig::default()).with_telemetry_backend(FrameBackend::DstHeadless);
    engine.project(&tree, &delta, viewport(), 0.0).unwrap();
    engine.commit(&mut tree, viewport(), Duration::ZERO);
    let original = tree.node_geometry(child).copied();
    assert_eq!(tree.node_bounds(child).unwrap().y, 60.0);
    assert_eq!(hit(&engine, &tree, 135.0, 35.0), Some(tree.root()));

    let delta = tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: port,
        update: ScrollUpdate::Resolve { offset: Vec2::new(0.0, 40.0), clamped: false },
    });
    engine.project(&tree, &delta, viewport(), 0.016).unwrap();
    engine.commit(&mut tree, viewport(), Duration::from_millis(16));
    assert_eq!(tree.node_geometry(child).copied(), original);
    assert_eq!(tree.node_bounds(child).unwrap().y, 20.0);
    assert!(tree.node_clip(child).unwrap().contains(Point::new(135.0, 35.0)));
    assert_eq!(hit(&engine, &tree, 135.0, 35.0), Some(child));
    assert_eq!(hit(&engine, &tree, 135.0, 45.0), Some(tree.root()));
}
