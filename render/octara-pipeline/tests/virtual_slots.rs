#![cfg(feature = "paint")]

use octara_model::geometry::{Point, Rect, Size, SlotOrigin, Vec2, VirtualExtent, WindowViewport};
use octara_model::identity::{NativeId, TreeId};
use octara_model::native::{NativeChange, NativeSlot, TypedNativeProps};
use octara_model::paint::Item;
use octara_model::scroll::{ScrollAnchorPolicy, ScrollAxes, ScrollPolicy as PortPolicy};
use octara_model::style::{FlexDirection, Overflow, Position as PositionMode, Radius, ScrollbarVisibility, StyleProp};
use octara_model::theme::{Fill, rgb};
use octara_pipeline::{NativeEngine, NativeEngineConfig};
use octara_runtime::HostEngine;
use octara_tree::tables::AuthoredStyle;
use octara_tree::{NodeChange, NodeContent, NodeId, NodeSpec, Retirement, RuntimeOp, ScrollUpdate, Tree};

fn engine() -> NativeEngine {
    NativeEngine::new(NativeEngineConfig { check_layout_cache: true, check_paint_cache: true, ..Default::default() })
}

fn tree() -> Tree {
    Tree::new(TreeId::new([22, 5], 1), Default::default())
}

fn viewport() -> WindowViewport {
    WindowViewport { size: Size::new(320.0, 240.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0 }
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
    let draw = engine.commit().draw.unwrap();

    let slot_bounds = Rect::new(27.0, 23.0, 40.0, 30.0);
    assert_eq!(engine.geometry(slot).unwrap().rect, Rect::new(0.0, 0.0, 40.0, 30.0));
    assert_eq!(engine.scroll_range(port).unwrap().max, Vec2::new(206.0, 278.0));
    assert_eq!(engine.interaction_bounds(slot), Some(slot_bounds));
    assert_eq!(engine.interaction_local_point(slot, Point::new(30.0, 34.0)), Some(Point::new(3.0, 11.0)));
    assert_eq!(hit(&engine, &tree, 30.0, 34.0), Some(slot));
    assert!(draw.quads().any(|quad| quad.source == slot && quad.rect == slot_bounds));
    assert_eq!(engine.interaction_bounds(overflow), Some(Rect::new(72.0, 29.0, 8.0, 8.0)));
    assert_ne!(hit(&engine, &tree, 74.0, 32.0), Some(overflow));
    assert!(!draw.quads().any(|quad| quad.source == overflow));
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
    let transform = octara_model::style::Transform3D::default().rotate_z(8.0);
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
    engine.project(&tree, &delta, viewport, 0.0).unwrap();
    let first = engine.commit().draw.unwrap();

    let before = engine.paint_metrics();
    let mut tx = tree.transaction();
    tx.change(tree.node_ref(slot), origin(12.75, 35.75));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport, 0.1).unwrap();
    let draw = engine.commit().draw.unwrap();
    let items = draw.placed_items_at(viewport.scale).map(|placed| placed.resolve().into_owned());
    let after = engine.paint_metrics();
    assert_eq!(after.drawings_compiled, before.drawings_compiled);
    assert_eq!(after.draw_keys_evaluated, before.draw_keys_evaluated);
    assert_eq!(after.subtrees_rebuilt - before.subtrees_rebuilt, 2);

    let mut clips = Vec::new();
    let mut verified = 0;
    for item in items {
        match item {
            Item::PushClip { source, .. } | Item::PushAxisClip { source, .. } => clips.push(source),
            Item::PopClip => {
                clips.pop().unwrap();
            }
            Item::PushTransform { source, rect, transform: value } if source == inner => {
                assert_eq!(value, transform);
                assert_eq!(rect, Rect::new(12.75, 25.75, 30.0, 20.0));
                assert!(clips.contains(&port) && clips.contains(&slot));
                assert!(!clips.contains(&inner));
                verified += 1;
            }
            Item::Quad(quad) if quad.source == content => {
                assert_eq!(quad.rect, Rect::new(12.75, 20.75, 10.0, 60.0));
                assert!(clips.contains(&inner));
                verified += 1;
            }
            Item::Quad(quad) if quad.source == fixed => {
                assert_eq!(quad.rect, Rect::new(48.25, 28.0, 8.0, 8.0));
                assert!(clips.contains(&slot) && !clips.contains(&inner));
                verified += 1;
            }
            Item::Native { source, rect, cut: true, .. } if source == native => {
                assert_eq!(rect, Rect::new(72.75, 55.75, 20.0, 20.0));
                assert!(clips.contains(&port) && clips.contains(&slot));
                verified += 1;
            }
            _ => {}
        }
    }
    assert_eq!(verified, 4);
    assert!(clips.is_empty());
    assert!(first.quads().any(|quad| quad.source == fixed && quad.rect == Rect::new(45.75, 22.5, 8.0, 8.0)));
    let thumb = |draw: &octara_model::paint::FrameScene| draw.quads().find(|quad| quad.source == inner).unwrap().rect;
    let previous = thumb(&first);
    assert_eq!(thumb(&draw), Rect::new(previous.x + 2.5, previous.y + 5.5, previous.w, previous.h));

    let frame = engine.publication().latest().unwrap();
    let placement = frame.native_changes.iter().find_map(|change| match change {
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
    tx.change(slot, style([Width(50.into()), Height(30.into()), OpacityMotion(octara_model::motion::Curve::Fade(0.5)), fill()]));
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
    engine.commit();
    let committed = Rect::new(10.25, 20.25, 50.0, 30.0);
    assert_eq!(engine.interaction_bounds(slot), Some(committed));

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(slot), origin(15.75, 230.75));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.1).unwrap();
    engine.rollback();
    assert_eq!(engine.interaction_bounds(slot), Some(committed));

    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(slot), Retirement::VisibleExit);
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.2).unwrap();
    let draw = engine.commit().draw.unwrap();
    assert_eq!(engine.interaction_bounds(slot), None);
    assert!(draw.quads().any(|quad| quad.source == slot && quad.rect == committed));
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
    engine.commit();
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
    engine.commit();
    assert_eq!(hit(&engine, &tree, 30.0, 25.0), Some(added));
    assert_eq!(row_layouts(&engine), layout);
    let mounted_layout = engine.layout_work();
    let mounted_paint = engine.paint_metrics();
    assert_eq!(mounted_layout.computes - before_layout.computes, 1);
    assert_eq!(mounted_layout.frames - before_layout.frames, 1);
    assert_eq!(mounted_paint.drawings_compiled - before_paint.drawings_compiled, 1);
    assert_eq!(mounted_paint.draw_keys_evaluated - before_paint.draw_keys_evaluated, 1);
    assert_eq!(mounted_paint.subtrees_rebuilt - before_paint.subtrees_rebuilt, 3);

    let mut tx = tree.transaction();
    tx.park(tree.node_ref(added));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.2).unwrap();
    let draw = engine.commit().draw.unwrap();
    assert_eq!(engine.geometry(added), None);
    assert_ne!(hit(&engine, &tree, 30.0, 25.0), Some(added));
    assert!(!draw.quads().any(|quad| quad.source == added));
    assert_eq!(row_layouts(&engine), layout);
    let parked_layout = engine.layout_work();
    let parked_paint = engine.paint_metrics();
    assert_eq!(parked_layout.computes, mounted_layout.computes);
    assert_eq!(parked_layout.frames - mounted_layout.frames, 1);
    assert_eq!(parked_paint.draw_keys_evaluated, mounted_paint.draw_keys_evaluated);
    assert_eq!(parked_paint.subtrees_rebuilt - mounted_paint.subtrees_rebuilt, 2);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(added), origin(0.0, 20.0));
    tx.place(tree.node_ref(port), 1, tree.node_ref(added));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.3).unwrap();
    engine.commit();
    assert_eq!(hit(&engine, &tree, 30.0, 25.0), Some(added));
    assert_eq!(engine.layout_work().computes, parked_layout.computes);
    assert_eq!(engine.paint_metrics().drawings_compiled, parked_paint.drawings_compiled);

    let delta = tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: port,
        update: ScrollUpdate::Resolve { offset: Vec2::new(0.0, 40.0), clamped: false },
    });
    engine.project(&tree, &delta, viewport(), 0.4).unwrap();
    engine.commit();
    let anchored = engine.interaction_bounds(rows[1]);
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
    let draw = engine.commit().draw.unwrap();
    assert_eq!(engine.layout_work().computes - before_resize.computes, 1);
    assert_eq!(engine.geometry(rows[0]).unwrap().rect.h, 30.0);
    assert_eq!(row_layouts(&engine)[1..], layout[1..]);
    assert_eq!(engine.interaction_bounds(rows[1]), anchored);
    assert!(draw.quads().any(|quad| quad.source == rows[1] && Some(quad.rect) == anchored));
    assert_eq!(engine.scroll_range(port).unwrap().max.y, 1_210.0);
    let after_resize = engine.paint_metrics();
    assert_eq!(after_resize.drawings_compiled - paint.drawings_compiled, 1);
    assert_eq!(after_resize.draw_keys_evaluated - paint.draw_keys_evaluated, 1);
    assert_eq!(after_resize.subtrees_rebuilt - paint.subtrees_rebuilt, 3);

    let before_evict = engine.layout_work();
    let paint = engine.paint_metrics();
    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(added), Retirement::Destroy);
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.6).unwrap();
    engine.commit();
    assert_eq!(engine.geometry(added), None);
    assert_eq!(engine.interaction_bounds(rows[1]), anchored);
    assert_eq!(engine.layout_work().computes, before_evict.computes);
    assert_eq!(engine.paint_metrics().draw_keys_evaluated, paint.draw_keys_evaluated);
    assert_eq!(engine.paint_metrics().subtrees_rebuilt - paint.subtrees_rebuilt, 2);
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
    tx.change(slot, style([MarginLeft(12.into()), fill()]));
    tx.change(slot, origin(6.0, 0.0));
    tx.place(port, 0, slot);
    let content = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(content, style([Width(54.into()), Height(20.into()), fill()]));
    tx.place(slot, 0, content);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let [port, slot, content] = [port, slot, content].map(|node| receipt.node(node).unwrap());
    let mut engine = engine();
    engine.project(&tree, &delta, viewport(), 0.0).unwrap();
    engine.commit();
    assert_eq!(engine.geometry(slot).unwrap().rect, Rect::new(0.0, 0.0, 54.0, 48.0));

    let before_extent = engine.layout_work();
    let paint = engine.paint_metrics();
    let mut tx = tree.transaction();
    tx.change(tree.node_ref(port), extent(420.0, 48.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.1).unwrap();
    engine.commit();
    assert_eq!(engine.scroll_range(port).unwrap().max.x, 330.0);
    assert_eq!(engine.layout_work().computes, before_extent.computes);
    assert_eq!(engine.layout_work().frames - before_extent.frames, 1);
    assert_eq!(engine.paint_metrics().drawings_compiled, paint.drawings_compiled);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(port), port_style(60.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.2).unwrap();
    engine.commit();
    assert_eq!(engine.geometry(slot).unwrap().rect, Rect::new(0.0, 0.0, 54.0, 58.0));

    let mut tx = tree.transaction();
    tx.park(tree.node_ref(slot));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.3).unwrap();
    engine.commit();
    assert_eq!(engine.geometry(content), None);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(content), style([Width(40.into()), Height(20.into()), fill()]));
    let extra = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(extra, style([Width(28.into()), Height(20.into()), fill()]));
    tx.place(tree.node_ref(slot), 1, extra);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let extra = receipt.node(extra).unwrap();
    engine.project(&tree, &delta, viewport(), 0.4).unwrap();
    engine.commit();
    assert_eq!(engine.geometry(extra), None);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(slot), origin(10.0, 0.0));
    tx.place(tree.node_ref(port), 0, tree.node_ref(slot));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.5).unwrap();
    engine.commit();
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
    engine.commit();
    assert_eq!(engine.geometry(port).unwrap().rect.h, 6.0);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(port), extent(120.0, 38.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.1).unwrap();
    engine.commit();
    assert_eq!(engine.geometry(port).unwrap().rect.h, 40.0);
    assert_eq!(engine.scroll_range(port).unwrap().max.y, 0.0);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(port), extent(120.0, 300.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.2).unwrap();
    engine.commit();
    assert_eq!(engine.geometry(port).unwrap().rect.h, 70.0);
    assert_eq!(engine.scroll_range(port).unwrap().max.y, 232.0);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(popup), popup_style(50.0));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.3).unwrap();
    engine.commit();
    assert_eq!(engine.geometry(port).unwrap().rect.h, 50.0);
    assert_eq!(engine.scroll_range(port).unwrap().max.y, 252.0);
}
