#![cfg(feature = "paint")]

use octara_core::model::capture::PaintSample;
use octara_core::model::geometry::{Point, Rect, Size, SlotOrigin, Vec2, VirtualExtent, WindowViewport};
use octara_core::model::identity::{FrameStamp, NativeId, TreeId};
use octara_core::model::native::{NativeChange, NativeSlot, TypedNativeProps};
use octara_core::model::scroll::{ScrollAnchorPolicy, ScrollAxes, ScrollPolicy as PortPolicy};
use octara_core::model::style::{FlexDirection, Overflow, Position as PositionMode, Radius, ScrollbarVisibility, StyleProp};
use octara_core::model::telemetry::FrameBackend;
use octara_core::model::theme::{Fill, rgb};
use octara_core::runtime::HostEngine;
use octara_core::tree::tables::AuthoredStyle;
use octara_core::tree::{NodeChange, NodeContent, NodeId, NodeSpec, Retirement, RuntimeOp, ScrollUpdate, Tree};
use octara_pipeline::{DrawRole, NativeEngine, NativeEngineConfig};
use std::time::Duration;

fn engine() -> NativeEngine {
    NativeEngine::new(NativeEngineConfig { check_layout_cache: true, ..Default::default() })
        .with_telemetry_backend(FrameBackend::DstHeadless)
}

fn commit(engine: &mut NativeEngine, tree: &mut Tree, viewport: WindowViewport, time: Duration) {
    engine.commit(tree, viewport.clone(), time);
    let publication = engine.sample(tree, viewport, time).unwrap().into_publication();
    let stamp = publication.stamp;
    assert!(engine.install_submitted(
        FrameStamp {
            tree: stamp.tree,
            frame: stamp.native_revision,
            surface_generation: 1,
            device_generation: 1,
            native_rev: stamp.native_revision,
            epoch: stamp.epoch,
            sample: PaintSample { revision: stamp.native_revision, sampled_at: stamp.sampled_at },
        },
        publication
    ));
}

fn quad_rect(engine: &mut NativeEngine, tree: &Tree, node: NodeId, clipped: bool) -> Option<Rect> {
    let latest = engine.latest()?;
    let frame = engine.sample_capture(tree, latest.viewport.clone(), latest.sampled_at).unwrap().observe().unwrap();
    frame
        .draws_for(node)
        .find(|draw| matches!(draw.role, DrawRole::Quad | DrawRole::Scrollbar(_)))
        .map(|draw| if clipped { draw.clipped_bounds() } else { draw.bounds() })
}
fn rotated(rect: Rect, about: Rect, transform: octara_core::model::style::Transform3D) -> Rect {
    let matrix = transform.device_matrix(about, 1.0);
    let mut limits = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    for (x, y) in [(rect.x, rect.y), (rect.right(), rect.y), (rect.right(), rect.bottom()), (rect.x, rect.bottom())] {
        let tx = matrix[0][0] * x + matrix[1][0] * y + matrix[3][0];
        let ty = matrix[0][1] * x + matrix[1][1] * y + matrix[3][1];
        limits = [limits[0].min(tx), limits[1].min(ty), limits[2].max(tx), limits[3].max(ty)];
    }
    Rect::new(limits[0], limits[1], limits[2] - limits[0], limits[3] - limits[1])
}

fn assert_rect(actual: Rect, expected: Rect) {
    let expected = [expected.x, expected.y, expected.w, expected.h];
    let actual = [actual.x, actual.y, actual.w, actual.h];
    assert!(actual.into_iter().zip(expected).all(|(got, expected)| (got - expected).abs() < 0.001), "{actual:?} != {expected:?}");
}

fn tree() -> Tree {
    Tree::new(TreeId::new([22, 5], 1), Default::default())
}

fn viewport() -> WindowViewport {
    WindowViewport { size: Size::new(320.0, 240.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() }
}

fn style(base: impl IntoIterator<Item = StyleProp>) -> NodeChange {
    NodeChange::Style(Box::new(AuthoredStyle { base: base.into_iter().collect(), ..Default::default() }))
}

fn fill() -> StyleProp {
    StyleProp::background(Some(Fill::Solid(rgb(0x4090b0).into())))
}

fn extent(width: f32, height: f32) -> NodeChange {
    NodeChange::VirtualExtent(Some(VirtualExtent { content_size: Size::new(width, height) }))
}

fn origin(x: f32, y: f32) -> NodeChange {
    NodeChange::SlotOrigin(Some(SlotOrigin(Point::new(x, y))))
}

fn hit(engine: &NativeEngine, tree: &Tree, x: f32, y: f32) -> Option<NodeId> {
    engine.hit_test(tree, Point::new(x, y)).and_then(|target| target.hit.node())
}

#[test]
fn two_dimensional_slots_use_client_coordinates_and_contain_fixed_descendants() {
    use StyleProp::*;

    let mut tree = tree();
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(
        port,
        style([
            Width(100.into()),
            Height(80.into()),
            BorderLeft(2.into()),
            BorderRight(4.into()),
            BorderTop(3.into()),
            BorderBottom(5.into()),
            OverflowX(Overflow::Scroll),
            OverflowY(Overflow::Scroll),
        ]),
    );
    tx.change(port, extent(300.0, 350.0));
    tx.place(tree.node_ref(tree.root()), 0, port);
    let slot = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(slot, style([Width(40.into()), Height(30.into()), fill()]));
    tx.change(slot, origin(125.0, 130.0));
    tx.place(port, 0, slot);
    let overflow = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(overflow, style([Position(PositionMode::Fixed), Left(45.into()), Top(6.into()), Width(8.into()), Height(8.into()), fill()]));
    tx.place(slot, 0, overflow);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let [port, slot, overflow] = [port, slot, overflow].map(|node| receipt.node(node).unwrap());
    delta.merge(tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: port,
        update: ScrollUpdate::Resolve { offset: Vec2::new(100.0, 110.0), clamped: false },
    }));

    let mut engine = engine();
    engine.project(&tree, &delta, viewport(), 0.0).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.0));

    let slot_bounds = Rect::new(27.0, 23.0, 40.0, 30.0);
    assert_eq!(engine.geometry(slot).unwrap().rect, Rect::new(0.0, 0.0, 40.0, 30.0));
    assert_eq!(engine.scroll_range(port).unwrap().max, Vec2::new(206.0, 278.0));
    assert_eq!(engine.interaction_bounds(&tree, slot), Some(slot_bounds));
    assert_eq!(engine.interaction_local_point(&tree, slot, Point::new(30.0, 34.0)), Some(Point::new(3.0, 11.0)));
    assert_eq!(hit(&engine, &tree, 30.0, 34.0), Some(slot));
    assert_eq!(quad_rect(&mut engine, &tree, slot, false), Some(slot_bounds));
    assert_eq!(engine.interaction_bounds(&tree, overflow), Some(Rect::new(72.0, 29.0, 8.0, 8.0)));
    assert_ne!(hit(&engine, &tree, 74.0, 32.0), Some(overflow));
    assert_eq!(quad_rect(&mut engine, &tree, overflow, true), None);
}

#[test]
fn moving_a_slot_preserves_scrolled_transforms_and_native_clips() {
    use StyleProp::*;

    let mut tree = tree();
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(port, style([Width(100.into()), Height(80.into()), OverflowY(Overflow::Scroll), Scrollbar(ScrollbarVisibility::Hidden)]));
    tx.change(port, extent(100.0, 300.0));
    tx.place(tree.node_ref(tree.root()), 0, port);
    let slot = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(slot, style([Width(70.into()), Height(40.into()), RadiusTopLeft(Radius::Px(4.0)), fill()]));
    tx.change(slot, origin(10.25, 30.25));
    tx.place(port, 0, slot);
    let inner = tx.create(NodeSpec::new(NodeContent::Box));
    let transform = octara_core::model::style::Transform3D::default().rotate_z(8.0);
    tx.change(
        inner,
        style([
            Width(30.into()),
            Height(20.into()),
            Direction(FlexDirection::Column),
            OverflowY(Overflow::Scroll),
            Scrollbar(ScrollbarVisibility::Always),
            StyleProp::transform_3d(Some(transform)),
        ]),
    );
    tx.place(slot, 0, inner);
    let content = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(content, style([Width(10.into()), Height(60.into()), Shrink(0.0), fill()]));
    tx.place(inner, 0, content);
    let fixed = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(
        fixed,
        style([Position(PositionMode::Fixed), Left(35.5.into()), Top(2.25.into()), Width(8.into()), Height(8.into()), fill()]),
    );
    tx.place(inner, 1, fixed);
    let native = tx.create(NodeSpec::new(NodeContent::Native { kind: "test.view", slot: NativeSlot::Underlay }));
    tx.change(native, NodeChange::NativeProps(TypedNativeProps::new((), None)));
    tx.change(native, style([Position(PositionMode::Fixed), Left(60.into()), Top(30.into()), Width(20.into()), Height(20.into())]));
    tx.place(slot, 1, native);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let [port, slot, inner, content, fixed, native] = [port, slot, inner, content, fixed, native].map(|node| receipt.node(node).unwrap());
    delta.merge(tree.apply_runtime(RuntimeOp::SetNativeLive { node: native, live: true }));
    delta.merge(tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: port,
        update: ScrollUpdate::Resolve { offset: Vec2::new(0.0, 10.0), clamped: false },
    }));
    delta.merge(tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: inner,
        update: ScrollUpdate::Resolve { offset: Vec2::new(0.0, 5.0), clamped: false },
    }));
    let mut engine = engine();
    let viewport = WindowViewport { scale: 2.0, ..viewport() };
    engine.project(&tree, &delta, viewport.clone(), 0.0).unwrap();
    commit(&mut engine, &mut tree, viewport.clone(), std::time::Duration::from_secs_f64(0.0));
    let previous_thumb = quad_rect(&mut engine, &tree, inner, false).unwrap();
    let initial_inner = tree.node_bounds(inner).unwrap();
    assert_rect(quad_rect(&mut engine, &tree, fixed, false).unwrap(), rotated(Rect::new(45.75, 22.5, 8.0, 8.0), initial_inner, transform));

    let before = engine.paint_metrics();
    let mut tx = tree.transaction();
    tx.change(tree.node_ref(slot), origin(12.75, 35.75));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport.clone(), 0.1).unwrap();
    commit(&mut engine, &mut tree, viewport, std::time::Duration::from_secs_f64(0.1));
    let after = engine.paint_metrics();
    assert_eq!(after.drawings_compiled, before.drawings_compiled);
    assert!(engine.interaction_bounds(&tree, inner).unwrap().w > 30.0);
    let moved_inner = tree.node_bounds(inner).unwrap();
    assert_rect(
        quad_rect(&mut engine, &tree, content, false).unwrap(),
        rotated(Rect::new(12.75, 20.75, 10.0, 60.0), moved_inner, transform),
    );
    assert_rect(quad_rect(&mut engine, &tree, fixed, false).unwrap(), rotated(Rect::new(48.25, 28.0, 8.0, 8.0), moved_inner, transform));
    assert_rect(
        quad_rect(&mut engine, &tree, inner, false).unwrap(),
        Rect::new(previous_thumb.x + 2.5, previous_thumb.y + 5.5, previous_thumb.w, previous_thumb.h),
    );
    let (_, publication) = engine.submitted().unwrap();
    let native_cutout = publication.placement_plan.placements.iter().find(|placement| placement.id == NativeId::from(native)).unwrap();
    assert_eq!(native_cutout.rect, Rect::new(72.75, 55.75, 20.0, 20.0));

    let mut changes = Vec::new();
    engine.take_native_changes(&mut changes);
    let placement = changes.iter().rev().find_map(|change| match change {
        NativeChange::Place { placements } => placements.iter().find(|place| place.id == NativeId::from(native)),
        _ => None,
    });
    let placement = placement.expect("native placement");
    assert_eq!(placement.rect, Rect::new(72.75, 55.75, 20.0, 20.0));
    assert_eq!(placement.clip, Rect::new(12.75, 25.75, 70.0, 40.0));
}

#[test]
fn a_visible_slot_exit_uses_its_committed_offset_after_rollback() {
    use StyleProp::*;

    let mut tree = tree();
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(port, style([Width(100.into()), Height(80.into()), OverflowY(Overflow::Scroll)]));
    tx.change(port, extent(100.0, 300.0));
    tx.place(tree.node_ref(tree.root()), 0, port);
    let slot = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(
        slot,
        style([
            Width(50.into()),
            Height(30.into()),
            Transition(std::sync::Arc::new(octara_core::model::motion::Transition::fade())),
            fill(),
        ]),
    );
    tx.change(slot, origin(10.25, 30.25));
    tx.place(port, 0, slot);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let [port, slot] = [port, slot].map(|node| receipt.node(node).unwrap());
    delta.merge(tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: port,
        update: ScrollUpdate::Resolve { offset: Vec2::new(0.0, 10.0), clamped: false },
    }));
    let mut engine = engine();
    engine.project(&tree, &delta, viewport(), 0.0).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.0));
    let committed = Rect::new(10.25, 20.25, 50.0, 30.0);
    assert_eq!(engine.interaction_bounds(&tree, slot), Some(committed));

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(slot), origin(15.75, 230.75));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.1).unwrap();
    engine.rollback();
    assert_eq!(engine.interaction_bounds(&tree, slot), Some(committed));

    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(slot), Retirement::VisibleExit);
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.2).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.2));
    assert_eq!(engine.interaction_bounds(&tree, slot), None);
    assert_eq!(quad_rect(&mut engine, &tree, slot, false), Some(committed));
}

#[test]
fn mount_park_and_resize_keep_surviving_slot_layout_and_paint_warm() {
    use StyleProp::*;

    let mut tree = tree();
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(
        port,
        style([
            Width(120.into()),
            Height(80.into()),
            Direction(FlexDirection::Column),
            OverflowY(Overflow::Scroll),
            StyleProp::scroll_policy(PortPolicy {
                axes: ScrollAxes::Y,
                anchor: ScrollAnchorPolicy::MaintainFirstVisible,
                ..Default::default()
            }),
        ]),
    );
    tx.change(port, extent(120.0, 1_280.0));
    tx.place(tree.node_ref(tree.root()), 0, port);
    let rows: Vec<_> = (0..32)
        .map(|row| {
            let slot = tx.create(NodeSpec::new(NodeContent::Box));
            tx.change(slot, style([Height(20.into()), fill()]));
            tx.change(slot, origin(0.0, row as f32 * 40.0));
            tx.place(port, row, slot);
            slot
        })
        .collect();
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let port = receipt.node(port).unwrap();
    let rows: Vec<_> = rows.into_iter().map(|node| receipt.node(node).unwrap()).collect();
    let mut engine = engine();
    engine.project(&tree, &delta, viewport(), 0.0).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.0));
    let row_layouts = |engine: &NativeEngine| rows.iter().map(|&node| engine.geometry(node).unwrap()).collect::<Vec<_>>();
    let layout = row_layouts(&engine);
    assert_eq!(layout[1].rect, Rect::new(0.0, 0.0, 120.0, 20.0));
    let before_layout = engine.layout_work();
    let before_paint = engine.paint_metrics();

    let mut tx = tree.transaction();
    let added = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(added, style([Height(20.into()), fill()]));
    tx.change(added, origin(0.0, 20.0));
    tx.place(tree.node_ref(port), 1, added);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let added = receipt.node(added).unwrap();
    engine.project(&tree, &delta, viewport(), 0.1).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.1));
    assert_eq!(hit(&engine, &tree, 30.0, 25.0), Some(added));
    assert_eq!(row_layouts(&engine), layout);
    let mounted_layout = engine.layout_work();
    let mounted_paint = engine.paint_metrics();
    assert_eq!(mounted_layout.computes - before_layout.computes, 1);
    assert_eq!(mounted_layout.frames - before_layout.frames, 1);
    assert_eq!(mounted_paint.drawings_compiled - before_paint.drawings_compiled, 1);

    let mut tx = tree.transaction();
    tx.park(tree.node_ref(added));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.2).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.2));
    assert_eq!(engine.geometry(added), None);
    assert_ne!(hit(&engine, &tree, 30.0, 25.0), Some(added));
    assert_eq!(quad_rect(&mut engine, &tree, added, true), None);
    assert_eq!(row_layouts(&engine), layout);
    let parked_layout = engine.layout_work();
    let parked_paint = engine.paint_metrics();
    assert_eq!(parked_layout.computes, mounted_layout.computes);
    assert_eq!(parked_layout.frames - mounted_layout.frames, 1);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(added), origin(0.0, 20.0));
    tx.place(tree.node_ref(port), 1, tree.node_ref(added));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.3).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.3));
    assert_eq!(hit(&engine, &tree, 30.0, 25.0), Some(added));
    assert_eq!(engine.layout_work().computes, parked_layout.computes);
    assert_eq!(engine.paint_metrics().drawings_compiled, parked_paint.drawings_compiled);

    let delta = tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: port,
        update: ScrollUpdate::Resolve { offset: Vec2::new(0.0, 40.0), clamped: false },
    });
    engine.project(&tree, &delta, viewport(), 0.4).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.4));
    let anchored = engine.interaction_bounds(&tree, rows[1]);
    let before_resize = engine.layout_work();
    let paint = engine.paint_metrics();
    let mut tx = tree.transaction();
    tx.change(tree.node_ref(rows[0]), style([Height(30.into()), fill()]));
    for (index, &row) in rows.iter().enumerate().skip(1) {
        tx.change(tree.node_ref(row), origin(0.0, index as f32 * 40.0 + 10.0));
    }
    tx.change(tree.node_ref(port), extent(120.0, 1_290.0));
    tx.adjust_virtual_scroll(tree.node_ref(port), Vec2::new(0.0, 10.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.5).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.5));
    assert_eq!(engine.layout_work().computes - before_resize.computes, 1);
    assert_eq!(engine.geometry(rows[0]).unwrap().rect.h, 30.0);
    assert_eq!(row_layouts(&engine)[1..], layout[1..]);
    assert_eq!(engine.interaction_bounds(&tree, rows[1]), anchored);
    assert_eq!(quad_rect(&mut engine, &tree, rows[1], false), anchored);
    assert_eq!(engine.scroll_range(port).unwrap().max.y, 1_210.0);
    let after_resize = engine.paint_metrics();
    assert_eq!(after_resize.drawings_compiled - paint.drawings_compiled, 1);

    let before_evict = engine.layout_work();
    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(added), Retirement::Destroy);
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.6).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.6));
    assert_eq!(engine.geometry(added), None);
    assert_eq!(engine.interaction_bounds(&tree, rows[1]), anchored);
    assert_eq!(engine.layout_work().computes, before_evict.computes);
}

#[test]
fn horizontal_slot_resolves_cross_axis_sizing_and_relayouts_after_a_parked_edit() {
    use StyleProp::*;

    let mut tree = tree();
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    let port_style = |height: f32| style([Width(90.into()), Height(height.into()), BorderTop(2.into()), OverflowX(Overflow::Scroll)]);
    tx.change(port, port_style(50.0));
    tx.change(port, extent(400.0, 48.0));
    tx.place(tree.node_ref(tree.root()), 0, port);
    let slot = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(slot, style([fill()]));
    tx.change(slot, origin(6.0, 0.0));
    tx.place(port, 0, slot);
    let content = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(content, style([Width(54.into()), Height(20.into()), fill()]));
    tx.place(slot, 0, content);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let [port, slot, content] = [port, slot, content].map(|node| receipt.node(node).unwrap());
    let mut engine = engine();
    engine.project(&tree, &delta, viewport(), 0.0).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.0));
    assert_eq!(engine.geometry(slot).unwrap().rect, Rect::new(0.0, 0.0, 54.0, 48.0));

    let before_extent = engine.layout_work();
    let paint = engine.paint_metrics();
    let mut tx = tree.transaction();
    tx.change(tree.node_ref(port), extent(420.0, 48.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.1).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.1));
    assert_eq!(engine.scroll_range(port).unwrap().max.x, 330.0);
    assert_eq!(engine.layout_work().computes, before_extent.computes);
    assert_eq!(engine.layout_work().frames - before_extent.frames, 1);
    assert_eq!(engine.paint_metrics().drawings_compiled, paint.drawings_compiled);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(port), port_style(60.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.2).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.2));
    assert_eq!(engine.geometry(slot).unwrap().rect, Rect::new(0.0, 0.0, 54.0, 58.0));

    let mut tx = tree.transaction();
    tx.park(tree.node_ref(slot));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.3).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.3));
    assert_eq!(engine.geometry(content), None);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(content), style([Width(40.into()), Height(20.into()), fill()]));
    let extra = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(extra, style([Width(28.into()), Height(20.into()), fill()]));
    tx.place(tree.node_ref(slot), 1, extra);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let extra = receipt.node(extra).unwrap();
    engine.project(&tree, &delta, viewport(), 0.4).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.4));
    assert_eq!(engine.geometry(extra), None);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(slot), origin(10.0, 0.0));
    tx.place(tree.node_ref(port), 0, tree.node_ref(slot));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.5).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.5));
    assert_eq!(engine.geometry(slot).unwrap().rect, Rect::new(0.0, 0.0, 68.0, 58.0));
    assert_eq!(hit(&engine, &tree, 52.0, 10.0), Some(extra));
}

#[test]
fn auto_virtual_scrollport_sizes_to_its_extent_with_port_and_parent_limits() {
    use StyleProp::*;

    let mut tree = tree();
    let mut tx = tree.transaction();
    let popup = tx.create(NodeSpec::new(NodeContent::Box));
    let popup_style = |height: f32| style([Direction(FlexDirection::Column), Width(120.into()), MaxHeight(height.into())]);
    tx.change(popup, popup_style(80.0));
    tx.place(tree.node_ref(tree.root()), 0, popup);
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(port, style([OverflowY(Overflow::Scroll), MaxHeight(70.into()), Shrink(1.0), BorderTop(2.into()), PaddingBottom(4.into())]));
    tx.change(port, extent(120.0, 0.0));
    tx.place(popup, 0, port);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let [popup, port] = [popup, port].map(|node| receipt.node(node).unwrap());
    let mut engine = engine();
    engine.project(&tree, &delta, viewport(), 0.0).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.0));
    assert_eq!(engine.geometry(port).unwrap().rect.h, 6.0);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(port), extent(120.0, 38.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.1).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.1));
    assert_eq!(engine.geometry(port).unwrap().rect.h, 40.0);
    assert_eq!(engine.scroll_range(port).unwrap().max.y, 0.0);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(port), extent(120.0, 300.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.2).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.2));
    assert_eq!(engine.geometry(port).unwrap().rect.h, 70.0);
    assert_eq!(engine.scroll_range(port).unwrap().max.y, 232.0);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(popup), popup_style(50.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.3).unwrap();
    commit(&mut engine, &mut tree, viewport(), std::time::Duration::from_secs_f64(0.3));
    assert_eq!(engine.geometry(port).unwrap().rect.h, 50.0);
    assert_eq!(engine.scroll_range(port).unwrap().max.y, 252.0);
}
