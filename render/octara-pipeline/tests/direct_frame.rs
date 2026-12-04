#![cfg(feature = "paint")]

use octara_core::model::backdrop::BackdropFilter;
use octara_core::model::geometry::{Point, Rect, Size, SlotOrigin, Vec2, VirtualExtent, WindowViewport};
use octara_core::model::identity::{NativeId, TreeId};
use octara_core::model::native::{NativeSlot, TypedNativeProps};
use octara_core::model::paint::{PaintInput, PaintProgram};
use octara_core::model::style::{Overflow, Radius, ScrollbarVisibility, StyleProp, Transform3D};
use octara_core::model::theme::{Color, Fill, rgb};
use octara_core::runtime::HostEngine;
use octara_core::tree::arbiter::ScrollbarAxis;
use octara_core::tree::tables::{AuthoredStyle, CustomPaintBinding, PaintSlot};
use octara_core::tree::{NodeChange, NodeContent, NodeSpec, RuntimeOp, ScrollUpdate, Tree, TreeDelta};
use octara_pipeline::{NativeEngine, NativeEngineConfig, SampledFrame};
use octara_render::frame::assets::CpuAssetResolver;
use octara_render::frame::{CLIP_ROOT, DrawKind, FrameWriter, NullFrameWriter, PassOp, RamFrame, RamFrameWriter};
use std::time::Duration;

fn viewport() -> WindowViewport {
    WindowViewport { size: Size::new(320.0, 240.0), scale: 2.0, ..Default::default() }
}

fn style(props: impl IntoIterator<Item = StyleProp>) -> NodeChange {
    NodeChange::Style(Box::new(AuthoredStyle { base: props.into_iter().collect(), ..Default::default() }))
}

fn rectangle(x: i32, y: i32, width: i32, height: i32) -> [StyleProp; 5] {
    use StyleProp::*;
    [Position(octara_core::model::style::Position::Absolute), Left(x.into()), Top(y.into()), Width(width.into()), Height(height.into())]
}

fn fill(color: Color) -> StyleProp {
    StyleProp::background(Some(Fill::Solid(color.into())))
}

fn engine() -> NativeEngine {
    NativeEngine::new(NativeEngineConfig { transparent_window: true, ..Default::default() })
}

fn project(engine: &mut NativeEngine, tree: &mut Tree, delta: &TreeDelta, now: Duration) {
    engine.project(tree, delta, viewport(), now.as_secs_f64()).unwrap();
    engine.commit(tree, viewport(), now);
}

fn emit(sample: &SampledFrame<'_>) -> RamFrame {
    let mut writer = RamFrameWriter::new(sample.viewport_px(), sample.viewport.scale);
    sample.emit(&mut writer, &mut CpuAssetResolver::default()).unwrap();
    writer.finish().unwrap()
}

fn rgba(color: Color) -> octara_render::frame::PackedColor {
    octara_render::frame::pack_color(color)
}

#[test]
fn direct_draws_follow_settled_opaque_order_and_recheck_visibility_after_commits() {
    let mut tree = Tree::new(TreeId::new([17, 25], 1), Default::default());
    let mut tx = tree.transaction();
    let root = tree.node_ref(tree.root());
    let red = tx.create(NodeSpec::new(NodeContent::Box));
    let blue = tx.create(NodeSpec::new(NodeContent::Box));
    let singular = tx.create(NodeSpec::new(NodeContent::Box));
    let green = tx.create(NodeSpec::new(NodeContent::Box));
    let red_style = |x| style(rectangle(x, 2, 17, 20).into_iter().chain([fill(rgb(0xff0000)), StyleProp::ZIndex(3)]));
    tx.change(red, red_style(4));
    tx.change(blue, style(rectangle(11, 11, 25, 27).into_iter().chain([fill(rgb(0x0000ff)), StyleProp::ZIndex(1)])));
    tx.change(
        singular,
        style(rectangle(70, 70, 40, 40).into_iter().chain([
            StyleProp::Position(octara_core::model::style::Position::Relative),
            StyleProp::transform_3d(Some(Transform3D::default().scale(0.0, 1.0, 1.0))),
        ])),
    );
    tx.change(green, style(rectangle(0, 0, 30, 30).into_iter().chain([fill(rgb(0x00ff00))])));
    tx.place(root, 0, red);
    tx.place(root, 1, blue);
    tx.place(root, 2, singular);
    tx.place(singular, 0, green);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let red = receipt.node(red).unwrap();
    delta.merge(tree.initial_delta());
    let mut engine = engine();
    project(&mut engine, &mut tree, &delta, Duration::ZERO);

    let sample = engine.sample(&tree, viewport(), Duration::ZERO).unwrap();
    let frame = emit(&sample);
    let view = frame.view();
    assert_eq!(view.streams.draws.iter().map(|draw| draw.color).collect::<Vec<_>>(), [rgba(rgb(0x0000ff)), rgba(rgb(0xff0000))]);
    assert_eq!(view.streams.pass_ops, &[PassOp::DrawSpan(0..2)]);
    let contact = sample.hit_test(Point::new(14.0, 14.0)).unwrap();
    assert_eq!(contact.hit.node(), Some(red));
    assert_eq!(sample.next_deadline(), None);
    assert!(!sample.has_unsupported_paint());

    for (x, expected) in [(500, 1), (4, 2)] {
        let mut tx = tree.transaction();
        tx.change(tree.node_ref(red), red_style(x));
        let (_, delta) = tree.apply(tx.finish()).unwrap();
        project(&mut engine, &mut tree, &delta, Duration::ZERO);
        let sample = engine.sample(&tree, viewport(), Duration::ZERO).unwrap();
        assert_eq!(emit(&sample).view().streams.draws.len(), expected);
    }
}

fn screen_point(position: Point, center: Point, angle: f32) -> Point {
    let (sine, cosine) = angle.to_radians().sin_cos();
    let (x, y) = (position.x - center.x, position.y - center.y);
    Point::new(center.x + x * cosine - y * sine, center.y + x * sine + y * cosine)
}

#[test]
fn nested_rotated_rounded_clips_share_draw_and_hit_geometry() {
    let mut tree = Tree::new(TreeId::new([17, 25], 2), Default::default());
    let mut tx = tree.transaction();
    let parent = tx.create(NodeSpec::new(NodeContent::Box));
    let inner = tx.create(NodeSpec::new(NodeContent::Box));
    let leaf = tx.create(NodeSpec::new(NodeContent::Box));
    let clipped = |geometry: [StyleProp; 5], angle| {
        style(geometry.into_iter().chain([
            StyleProp::OverflowX(Overflow::Hidden),
            StyleProp::OverflowY(Overflow::Hidden),
            StyleProp::RadiusTopLeft(Radius::Px(12.0)),
            StyleProp::RadiusTopRight(Radius::Px(12.0)),
            StyleProp::RadiusBottomRight(Radius::Px(12.0)),
            StyleProp::RadiusBottomLeft(Radius::Px(12.0)),
            StyleProp::transform_3d(Some(Transform3D::default().rotate_z(angle))),
        ]))
    };
    tx.change(parent, clipped(rectangle(40, 60, 80, 80), 30.0));
    tx.change(inner, clipped(rectangle(4, 5, 72, 72), -18.0));
    tx.change(leaf, style(rectangle(0, 0, 72, 72).into_iter().chain([fill(rgb(0x00ee44))])));
    tx.place(tree.node_ref(tree.root()), 0, parent);
    tx.place(parent, 0, inner);
    tx.place(inner, 0, leaf);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let leaf = receipt.node(leaf).unwrap();
    delta.merge(tree.initial_delta());
    let mut engine = engine();
    project(&mut engine, &mut tree, &delta, Duration::ZERO);
    let sample = engine.sample(&tree, viewport(), Duration::ZERO).unwrap();
    assert_eq!(sample.hit_test(Point::new(80.0, 100.0)).unwrap().hit.node(), Some(leaf));
    let outer_center = Point::new(80.0, 100.0);
    let inner_center = Point::new(80.0, 101.0);
    let sharp_corner = screen_point(screen_point(Point::new(45.0, 66.0), inner_center, -18.0), outer_center, 30.0);
    assert_ne!(sample.hit_test(sharp_corner).and_then(|hit| hit.hit.node()), Some(leaf));
    assert_eq!(sample.hit_world().source_point(leaf, sharp_corner), None);

    let ram = emit(&sample);
    let view = ram.view();
    let draw = &view.streams.draws[0];
    assert_eq!(draw.kind, DrawKind::Quad as u32);
    let innermost = view.streams.clip_nodes[draw.clip_chain_id as usize];
    let outer = view.streams.clip_nodes[innermost.parent_id as usize];
    assert_eq!(outer.parent_id, CLIP_ROOT);
    assert_ne!(outer.transform_id, innermost.transform_id);
    assert_eq!(view.streams.clip_shapes[innermost.shape_id as usize].radii, [12.0; 4]);
    assert_eq!(view.streams.clip_shapes[outer.shape_id as usize].radii, [12.0; 4]);

    let mut null = NullFrameWriter::new(sample.viewport_px(), sample.viewport.scale);
    sample.emit(&mut null, &mut CpuAssetResolver::default()).unwrap();
    assert_eq!(null.seal().unwrap(), *view.header);
    assert_eq!(sample.hit_test(Point::new(80.0, 100.0)).unwrap().hit.node(), Some(leaf));
}

#[test]
fn scrollbar_axes_share_geometry_and_idle_always_bars_request_no_tick() {
    let mut tree = Tree::new(TreeId::new([17, 25], 3), Default::default());
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    let port_style = |mode| {
        style(rectangle(0, 0, 36, 28).into_iter().chain([
            StyleProp::OverflowX(Overflow::Scroll),
            StyleProp::OverflowY(Overflow::Scroll),
            StyleProp::Scrollbar(mode),
        ]))
    };
    tx.change(port, port_style(ScrollbarVisibility::Always));
    tx.change(port, NodeChange::VirtualExtent(Some(VirtualExtent { content_size: Size::new(72.0, 56.0) })));
    tx.place(tree.node_ref(tree.root()), 0, port);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let port = receipt.node(port).unwrap();
    delta.merge(tree.initial_delta());
    delta.merge(tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: port,
        update: ScrollUpdate::Resolve { offset: Vec2::new(9.0, 14.0), clamped: false },
    }));
    let mut engine = engine();
    project(&mut engine, &mut tree, &delta, Duration::ZERO);
    let sample = engine.sample(&tree, viewport(), Duration::ZERO).unwrap();
    assert_eq!(sample.next_deadline(), None);
    let frame = emit(&sample);
    assert_eq!(
        frame.view().streams.draws.iter().map(|draw| draw.bounds).collect::<Vec<_>>(),
        [[29.0, 5.0, 34.0, 11.0], [4.5, 21.0, 14.5, 26.0],]
    );
    let v = sample.scrollbar_hit(Point::new(31.0, 8.0)).unwrap().key;
    let h = sample.scrollbar_hit(Point::new(7.0, 24.0)).unwrap().key;
    assert_eq!(v.axis, ScrollbarAxis::Vertical);
    assert_eq!(h.axis, ScrollbarAxis::Horizontal);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(port), port_style(ScrollbarVisibility::Auto));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    project(&mut engine, &mut tree, &delta, Duration::from_secs(2));
    let sample = engine.sample(&tree, viewport(), Duration::from_secs(2)).unwrap();
    assert_eq!(sample.next_deadline(), None);
    assert!(emit(&sample).view().streams.draws.is_empty());
    assert!(engine.update_scrollbars(Some(v), Some(h)));
    let sample = engine.sample(&tree, viewport(), Duration::from_secs(3)).unwrap();
    assert_eq!(sample.next_deadline(), None);
    assert_eq!(emit(&sample).view().streams.draws.len(), 2);

    let delta = tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: port,
        update: ScrollUpdate::Resolve { offset: Vec2::new(27.0, 21.0), clamped: false },
    });
    project(&mut engine, &mut tree, &delta, Duration::from_secs(4));
    let sample = engine.sample(&tree, viewport(), Duration::from_secs(4)).unwrap();
    let frame = emit(&sample);
    assert_eq!(sample.next_deadline(), None);
    assert_eq!(
        frame.view().streams.draws.iter().map(|draw| draw.bounds).collect::<Vec<_>>(),
        [[29.0, 6.5, 34.0, 12.5], [9.5, 21.0, 19.5, 26.0],]
    );
    assert!(engine.update_scrollbars(None, None));
    let capture = engine.sample_capture(&tree, viewport(), Duration::from_millis(4500)).unwrap();
    assert_eq!(capture.next_deadline(), Some(Duration::from_millis(5200)));
    let sample = engine.sample(&tree, viewport(), Duration::from_secs(5)).unwrap();
    assert_eq!(sample.next_deadline(), Some(Duration::from_millis(5700)));
    assert_eq!(emit(&sample).view().streams.draws.len(), 2);
    let sample = engine.sample(&tree, viewport(), Duration::from_millis(5815)).unwrap();
    assert!(sample.next_deadline().unwrap() > Duration::from_millis(5815));
    assert_eq!(emit(&sample).view().streams.draws.len(), 2);
    let sample = engine.sample(&tree, viewport(), Duration::from_secs(6)).unwrap();
    assert_eq!(sample.next_deadline(), None);
    assert!(emit(&sample).view().streams.draws.is_empty());
}

#[test]
fn virtual_extent_scroll_only_visits_mounted_rows_and_keeps_shaped_text() {
    let mut tree = Tree::new(TreeId::new([17, 25], 4), Default::default());
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(port, style(rectangle(0, 0, 160, 90).into_iter().chain([StyleProp::OverflowY(Overflow::Scroll)])));
    tx.change(port, NodeChange::VirtualExtent(Some(VirtualExtent { content_size: Size::new(160.0, 2_000_000.0) })));
    tx.place(tree.node_ref(tree.root()), 0, port);
    for index in 0..12 {
        let row = tx.create(NodeSpec::new(NodeContent::Text(format!("Row {index}").into())));
        tx.change(row, style([StyleProp::Width(160.into()), StyleProp::Height(20.into()), StyleProp::Shrink(0.0)]));
        tx.change(row, NodeChange::SlotOrigin(Some(SlotOrigin(Point::new(0.0, index as f32 * 20.0)))));
        tx.place(port, index, row);
    }
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let port = receipt.node(port).unwrap();
    delta.merge(tree.initial_delta());
    let mut engine = engine();
    project(&mut engine, &mut tree, &delta, Duration::ZERO);
    let before = engine.text_work();
    for frame in 0..5 {
        let delta = tree.apply_runtime(RuntimeOp::UpdateScroll {
            node: port,
            update: ScrollUpdate::Resolve { offset: Vec2::new(0.0, frame as f32 * 12.0), clamped: false },
        });
        let now = Duration::from_millis(frame * 9);
        project(&mut engine, &mut tree, &delta, now);
        let sample = engine.sample(&tree, viewport(), now).unwrap();
        assert!(sample.visited_nodes() <= 15);
        assert!(!emit(&sample).view().streams.draws.is_empty());
        assert_eq!(engine.text_work().shapes_built, before.shapes_built);
        assert_eq!(engine.text_work().line_breaks, before.line_breaks);
    }
}

fn backdrop(program: impl Into<PaintProgram>) -> NodeChange {
    NodeChange::Paint(Box::new(PaintSlot {
        custom: Some(CustomPaintBinding { program: program.into(), input: PaintInput::from([0.0; 4]), mount: Default::default() }),
        transition: None,
    }))
}

#[test]
fn group_opacity_and_two_backdrops_keep_order_in_the_direct_stream() {
    let mut tree = Tree::new(TreeId::new([17, 25], 5), Default::default());
    let mut tx = tree.transaction();
    let group = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(group, style(rectangle(4, 6, 85, 85).into_iter().chain([StyleProp::Opacity(0.5)])));
    for index in 0..5 {
        let node = tx.create(NodeSpec::new(NodeContent::Box));
        tx.change(node, style(rectangle(index as i32 * 5, 0, 40, 40).into_iter().chain([fill(Color::WHITE)])));
        if index % 2 == 1 {
            let filter = if index == 1 { BackdropFilter::liquid_glass(9.0) } else { BackdropFilter::new(18.0) };
            tx.change(node, backdrop(filter));
        }
        tx.place(group, index, node);
    }
    tx.place(tree.node_ref(tree.root()), 0, group);
    let (_, mut delta) = tree.apply(tx.finish()).unwrap();
    delta.merge(tree.initial_delta());
    let mut engine = engine();
    project(&mut engine, &mut tree, &delta, Duration::ZERO);
    let sample = engine.sample(&tree, viewport(), Duration::ZERO).unwrap();
    let frame = emit(&sample);
    let view = frame.view();
    assert!(matches!(view.streams.pass_ops, [
        PassOp::BeginGroup { rect: [4.0, 6.0, 64.0, 46.0], opacity: 0.5, .. },
        PassOp::DrawSpan(first),
        PassOp::BackdropBlur { sigma_px: 6.0, style, .. },
        PassOp::DrawSpan(middle),
        PassOp::BackdropBlur { sigma_px: 12.0, .. },
        PassOp::DrawSpan(last),
        PassOp::EndGroup,
    ] if *first == (0..1) && *middle == (1..2) && *last == (2..3) && *style == BackdropFilter::liquid_glass(9.0).into()));
    assert!(view.streams.draws.iter().all(|draw| view.streams.transforms[draw.transform_id as usize].opacity == 1.0));
}

#[test]
fn native_placement_and_cutout_share_the_sampled_transform() {
    let mut tree = Tree::new(TreeId::new([17, 25], 6), Default::default());
    let mut tx = tree.transaction();
    let child = tx.create(NodeSpec::new(NodeContent::Native { kind: "test.view", slot: NativeSlot::Underlay }));
    tx.change(child, NodeChange::NativeProps(TypedNativeProps::new((), None)));
    tx.change(
        child,
        style(
            rectangle(20, 30, 40, 50).into_iter().chain([StyleProp::transform_3d(Some(Transform3D::default().translate(5.0, 7.0, 0.0)))]),
        ),
    );
    tx.place(tree.node_ref(tree.root()), 0, child);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let child = receipt.node(child).unwrap();
    delta.merge(tree.initial_delta());
    delta.merge(tree.apply_runtime(RuntimeOp::SetNativeLive { node: child, live: true }));
    let mut engine = engine();
    project(&mut engine, &mut tree, &delta, Duration::ZERO);
    let sample = engine.sample(&tree, viewport(), Duration::from_secs(1)).unwrap();
    let placement = sample.native_placement(NativeId::from(child)).unwrap();
    assert_eq!(placement.rect, Rect::new(25.0, 37.0, 40.0, 50.0));
    assert_eq!(sample.placement_plan.stamp, sample.stamp);
    let frame = emit(&sample);
    let view = frame.view();
    let cutout = view.streams.draws.iter().find(|draw| draw.kind == DrawKind::Cutout as u32).unwrap();
    let transform = view.streams.transforms[cutout.transform_id as usize];
    assert_eq!(cutout.bounds, [0.0, 0.0, 40.0, 50.0]);
    assert_eq!(transform.m[4..6], [25.0, 37.0]);
    let publication = sample.into_publication();
    let regions = publication.native_hit_regions();
    assert_eq!(regions.native_at(Point::new(30.0, 45.0)), Some(NativeId::from(child)));
    assert_eq!(regions.rectangular_layers(), Some(vec![(Rect::new(25.0, 37.0, 40.0, 50.0), true)]));
}

#[test]
fn an_anchor_flips_against_the_current_sampled_scroll_offset() {
    use octara_core::model::geometry::Placement;
    use octara_core::model::overlay::AnchorTarget;
    use octara_core::model::scroll::{ActiveScrollTrack, ScrollActivity, ScrollState, ScrollTrack};
    use octara_core::tree::transaction::OverlaySpec;

    let mut tree = Tree::new(TreeId::new([17, 25], 7), Default::default());
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    let anchor = tx.create(NodeSpec::new(NodeContent::Box));
    let panel = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(port, style(rectangle(0, 0, 180, 240).into_iter().chain([StyleProp::OverflowY(Overflow::Scroll)])));
    tx.change(port, NodeChange::VirtualExtent(Some(VirtualExtent { content_size: Size::new(180.0, 600.0) })));
    tx.change(anchor, style(rectangle(20, 220, 20, 16).into_iter().chain([fill(rgb(0xff0000))])));
    tx.change(panel, style([StyleProp::Width(50.into()), StyleProp::Height(22.into()), fill(rgb(0x0000ff))]));
    tx.change(
        panel,
        NodeChange::Overlay(OverlaySpec {
            target: Some((AnchorTarget::Node(anchor.into()), Placement::BELOW.fit(false))),
            ..Default::default()
        }),
    );
    tx.place(tree.node_ref(tree.root()), 0, port);
    tx.place(port, 0, anchor);
    tx.place(tree.node_ref(tree.overlay_root()), 0, panel);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let [port, anchor, panel] = [port, anchor, panel].map(|node| receipt.node(node).unwrap());
    delta.merge(tree.initial_delta());
    let track = ScrollTrack::Decay { origin: Vec2::default(), velocity: Vec2::new(0.0, 240.0), rate_per_ms: 0.999, start_s: 0.0 };
    delta.merge(tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: port,
        update: ScrollUpdate::Motion {
            state: ScrollState { activity: ScrollActivity::Momentum, ..ScrollState::default() },
            track: Some(ActiveScrollTrack { track, horizon_time: 1.0 }),
        },
    }));
    let mut engine = engine();
    project(&mut engine, &mut tree, &delta, Duration::ZERO);
    let before = engine.sample(&tree, viewport(), Duration::ZERO).unwrap();
    assert_eq!(before.visual_bounds(anchor), Some(Rect::new(20.0, 220.0, 20.0, 16.0)));
    assert_eq!(before.visual_bounds(panel), Some(Rect::new(20.0, 194.0, 50.0, 22.0)));

    let now = Duration::from_millis(200);
    let after = engine.sample(&tree, viewport(), now).unwrap();
    let target_y = 220.0 - (track.sample(now.as_secs_f64()).0.y * 2.0).round() / 2.0;
    assert_eq!(after.visual_bounds(anchor), Some(Rect::new(20.0, target_y, 20.0, 16.0)));
    assert_eq!(after.visual_bounds(panel), Some(Rect::new(20.0, target_y + 20.0, 50.0, 22.0)));
    assert_eq!(after.stamp.native_revision, 1);
    assert!(after.next_deadline().is_some_and(|deadline| deadline > now));
}

#[cfg(feature = "a11y")]
#[test]
fn sampled_editor_accessibility_and_selection_follow_the_same_world() {
    use octara_core::model::input::{EditorCommand, EditorEvent};
    use octara_core::runtime::engine::AccessibilityConsumer;
    use octara_core::tree::editor::{EditorAction, EditorSession};
    use octara_core::tree::tables::EditorSlot;

    let mut tree = Tree::new(TreeId::new([17, 25], 8), Default::default());
    let mut tx = tree.transaction();
    let editor = tx.create(NodeSpec::new(NodeContent::TextInput(Box::new(EditorSlot::new("Text selection")))));
    tx.change(
        editor,
        style(
            rectangle(20, 30, 150, 40).into_iter().chain([StyleProp::transform_3d(Some(Transform3D::default().translate(9.0, 11.0, 0.0)))]),
        ),
    );
    tx.place(tree.node_ref(tree.root()), 0, editor);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let node = receipt.node(editor).unwrap();
    delta.merge(tree.initial_delta());
    delta.merge(tree.apply_runtime(RuntimeOp::SetFocus { node: Some(node), visible: true }));
    let session = EditorSession::active(&tree).unwrap();
    let EditorAction::Apply(update) = session
        .route(EditorEvent::Command {
            session: session.id(),
            expected_rev: session.editor().document_rev(),
            command: EditorCommand::SelectAll,
        })
        .unwrap()
    else {
        panic!("expected selection update");
    };
    delta.merge(tree.apply_runtime(RuntimeOp::EditorApply { node, update }));
    let mut engine = engine().with_telemetry_backend(octara_core::model::telemetry::FrameBackend::DstHeadless);
    engine.set_accessibility_active(&tree, AccessibilityConsumer::Inspector, true);
    project(&mut engine, &mut tree, &delta, Duration::ZERO);
    let reference = (engine.caret_rect(&tree, node), engine.selection_rect(&tree, node), engine.geometry(node));
    let sample = engine.sample(&tree, viewport(), Duration::ZERO).unwrap();
    assert!(sample.editor_caret().is_some());
    assert!(sample.selection(node).is_some());
    assert_eq!((sample.editor_caret(), sample.selection(node), sample.geometry(node)), reference);
    let update = sample.accessibility().unwrap();
    let id = octara_pipeline::a11y::node_identity(node);
    assert_eq!(update.focus, id);
    let semantic = &update.nodes.iter().find(|(candidate, _)| *candidate == id).unwrap().1;
    assert_eq!(semantic.value(), Some("Text selection"));
    let origin = semantic.transform().unwrap().as_coeffs();
    assert_eq!(&origin[4..6], &[29.0, 41.0]);
    assert_eq!(sample.hit_test(Point::new(32.0, 45.0)).unwrap().hit.node(), Some(node));
}

#[test]
fn direct_queries_keep_the_last_submitted_geometry_until_the_new_stamp_is_accepted() {
    use octara_core::model::capture::PaintSample;
    use octara_core::model::identity::FrameStamp;

    let mut tree = Tree::new(TreeId::new([17, 25], 9), Default::default());
    let mut tx = tree.transaction();
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    let child_style = |x| style(rectangle(x, 5, 30, 30).into_iter().chain([fill(Color::WHITE)]));
    tx.change(child, child_style(5));
    tx.place(tree.node_ref(tree.root()), 0, child);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let child = receipt.node(child).unwrap();
    delta.merge(tree.initial_delta());
    let mut engine = NativeEngine::new(NativeEngineConfig { transparent_window: true, ..Default::default() })
        .with_telemetry_backend(octara_core::model::telemetry::FrameBackend::NativeMetal);
    project(&mut engine, &mut tree, &delta, Duration::ZERO);
    let stamp_for = |frame, sample: octara_pipeline::SampleStamp| FrameStamp {
        tree: sample.tree,
        frame,
        surface_generation: 1,
        device_generation: 1,
        native_rev: sample.native_revision,
        epoch: sample.epoch,
        sample: PaintSample { revision: sample.native_revision, sampled_at: sample.sampled_at },
    };
    let point = Point::new(7.0, 7.0);
    assert!(engine.hit_test(&tree, point).is_none());
    let sample = engine.sample(&tree, viewport(), Duration::ZERO).unwrap().into_publication();
    let stamp = stamp_for(1, sample.stamp);
    assert!(engine.install_submitted(stamp, sample));
    assert_eq!(engine.hit_test(&tree, point).unwrap().hit.node(), Some(child));

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(child), child_style(100));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    let now = Duration::from_millis(10);
    project(&mut engine, &mut tree, &delta, now);
    let prepared = engine.sample(&tree, viewport(), now).unwrap().into_publication();
    let mismatched = FrameStamp { epoch: stamp.epoch, ..stamp_for(2, prepared.stamp) };
    assert!(!engine.install_submitted(mismatched, prepared));
    assert_eq!(engine.hit_test(&tree, point).unwrap().hit.node(), Some(child));

    let ready = engine.sample(&tree, viewport(), now).unwrap().into_publication();
    let stamp = stamp_for(2, ready.stamp);
    assert!(engine.install_submitted(stamp, ready));
    assert_ne!(engine.hit_test(&tree, point).unwrap().hit.node(), Some(child));
    let moved = Point::new(101.0, 7.0);
    assert_eq!(engine.hit_test(&tree, moved).unwrap().hit.node(), Some(child));

    let older = engine.sample(&tree, viewport(), now).unwrap().into_publication();
    let older_stamp = stamp_for(3, older.stamp);
    let mut replacement = Tree::new(tree.id().next_generation().unwrap(), Default::default());
    let delta = replacement.initial_delta();
    project(&mut engine, &mut replacement, &delta, now);
    assert!(engine.sample(&tree, viewport(), now).is_err());
    assert!(!engine.install_submitted(older_stamp, older));
    let publication = engine.sample(&replacement, viewport(), now).unwrap().into_publication();
    let replacement_stamp = stamp_for(4, publication.stamp);
    assert!(engine.install_submitted(replacement_stamp, publication));
    assert_eq!(engine.submitted().unwrap().0.tree, replacement.id());
}

#[test]
fn explicit_custom_pass_preserves_order_and_requests_volatile_ticks() {
    use octara_core::model::custom::{CustomPass, CustomPassMode};

    let mut tree = Tree::new(TreeId::new([17, 25], 10), Default::default());
    let mut tx = tree.transaction();
    for index in 0..3 {
        let node = tx.create(NodeSpec::new(NodeContent::Box));
        tx.change(node, style(rectangle(index as i32 * 10, 0, 50, 40).into_iter().chain([fill(Color::WHITE)])));
        if index == 1 {
            tx.change(node, backdrop(CustomPass::new(CustomPassMode::Volatile)));
        }
        tx.place(tree.node_ref(tree.root()), index, node);
    }
    let (_, mut delta) = tree.apply(tx.finish()).unwrap();
    delta.merge(tree.initial_delta());
    let mut engine = engine();
    project(&mut engine, &mut tree, &delta, Duration::ZERO);
    let sample = engine.sample(&tree, viewport(), Duration::ZERO).unwrap();
    assert!(!sample.has_unsupported_paint());
    assert!(sample.next_deadline().is_some());
    let mut writer = RamFrameWriter::new(sample.viewport_px(), sample.viewport.scale);
    let mut resolver = CpuAssetResolver::default();
    sample.emit(&mut writer, &mut resolver).unwrap();
    let frame = writer.finish().unwrap();
    let assets = resolver.finish();
    assert_eq!(frame.view().streams.pass_ops, [PassOp::DrawSpan(0..1), PassOp::CustomPass { pass_id: 0 }, PassOp::DrawSpan(1..2)]);
    let binding = assets.custom_pass(0).unwrap();
    assert_eq!(binding.rect, [0.0, 0.0, 50.0, 40.0]);
    assert_eq!(frame.view().streams.transforms[binding.transform_id as usize].m[4..6], [10.0, 0.0]);
    assert_eq!(binding.program.downcast_ref::<CustomPass>().unwrap().mode(), CustomPassMode::Volatile);
}

#[test]
fn retiring_paint_freezes_submitted_geometry_until_the_authored_track_finishes() {
    use octara_core::model::{
        capture::PaintSample,
        identity::FrameStamp,
        input::HostReply,
        motion::{Animation, Transition, TransitionOffset, TransitionPhase},
    };
    use octara_core::tree::Retirement;

    let mut tree = Tree::new(TreeId::new([17, 25], 11), Default::default());
    let mut tx = tree.transaction();
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(
        child,
        style(rectangle(5, 7, 15, 20).into_iter().chain([
            fill(Color::WHITE),
            StyleProp::Transition(std::sync::Arc::new(Transition::asymmetric(
                Transition::fade().insert,
                TransitionPhase::new(Animation::EaseInOut(0.5), 1.0, TransitionOffset::None),
            ))),
        ])),
    );
    tx.place(tree.node_ref(tree.root()), 0, child);
    let following = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(following, style(rectangle(10, 8, 12, 18).into_iter().chain([fill(rgb(0x0000ff))])));
    tx.place(tree.node_ref(tree.root()), 1, following);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let child = receipt.node(child).unwrap();
    delta.merge(tree.initial_delta());
    let mut engine = NativeEngine::new(NativeEngineConfig { transparent_window: true, ..Default::default() });
    project(&mut engine, &mut tree, &delta, Duration::ZERO);
    let publication = engine.sample(&tree, viewport(), Duration::ZERO).unwrap().into_publication();
    let sample = publication.stamp;
    let stamp = FrameStamp {
        tree: sample.tree,
        frame: 1,
        surface_generation: 1,
        device_generation: 1,
        native_rev: sample.native_revision,
        epoch: sample.epoch,
        sample: PaintSample { revision: sample.native_revision, sampled_at: sample.sampled_at },
    };
    assert!(engine.install_submitted(stamp, publication));

    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(child), Retirement::VisibleExit);
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    let start = Duration::from_millis(100);
    let staged = engine.project(&tree, &delta, viewport(), start.as_secs_f64()).unwrap();
    assert!(staged.replies.is_empty());
    engine.rollback();
    let staged = engine.project(&tree, &delta, viewport(), start.as_secs_f64()).unwrap();
    assert!(staged.replies.is_empty());
    assert_eq!(staged.next_deadline, Some(Duration::from_millis(600)));
    engine.commit(&mut tree, viewport(), start);
    let half = Duration::from_millis(350);
    let sample = engine.sample(&tree, viewport(), half).unwrap();
    assert_ne!(sample.hit_test(Point::new(6.0, 8.0)).and_then(|hit| hit.hit.node()), Some(child));
    let frame = emit(&sample);
    let view = frame.view();
    assert_eq!(view.streams.draws.len(), 2);
    assert_eq!([view.streams.draws[0].color, view.streams.draws[1].color], [rgba(Color::WHITE), rgba(rgb(0x0000ff))]);
    let transform = view.streams.transforms[view.streams.draws[0].transform_id as usize];
    assert_eq!(transform.m[4..6], [5.0, 7.0]);
    assert!((transform.opacity - 0.5).abs() < 1.0e-5);

    let ticket = tree.pending_exit(child).unwrap();
    let end = engine.project(&tree, &TreeDelta::default(), viewport(), 0.61).unwrap();
    assert!(matches!(end.replies.as_slice(), [HostReply::ExitFinished(ticket_done)] if *ticket_done == ticket));
}

#[test]
fn projective_paint_reports_affine_fallback_and_remains_hittable() {
    use octara_core::model::diagnostics::codes::PROJECTIVE_NATIVE_TRANSFORM;

    let mut tree = Tree::new(TreeId::new([17, 25], 12), Default::default());
    let mut tx = tree.transaction();
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(
        child,
        style(
            rectangle(20, 35, 50, 50)
                .into_iter()
                .chain([fill(Color::WHITE), StyleProp::transform_3d(Some(Transform3D::default().perspective(80.0).rotate_y(50.0)))]),
        ),
    );
    tx.place(tree.node_ref(tree.root()), 0, child);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let child = receipt.node(child).unwrap();
    delta.merge(tree.initial_delta());
    let mut engine = engine();
    project(&mut engine, &mut tree, &delta, Duration::ZERO);
    let sample = engine.sample(&tree, viewport(), Duration::ZERO).unwrap();
    assert_eq!(sample.diagnostics().map(|diagnostic| diagnostic.code.id).collect::<Vec<_>>(), [PROJECTIVE_NATIVE_TRANSFORM.id]);
    let frame = emit(&sample);
    let view = frame.view();
    assert_eq!(view.streams.transforms[view.streams.draws[0].transform_id as usize].m, [1.0, 0.0, 0.0, 1.0, 20.0, 35.0]);
    assert_eq!(sample.hit_test(Point::new(25.0, 40.0)).unwrap().hit.node(), Some(child));
}

#[test]
fn periodic_samples_only_request_frames_when_the_element_intersects_its_clip() {
    use octara_core::model::motion::PeriodicMotion;
    use std::sync::Arc;

    for periodic in
        [PeriodicMotion::Spin { period: Duration::from_millis(850) }, PeriodicMotion::pulse(0.5..=1.0, Duration::from_millis(850))]
    {
        let mut tree = Tree::new(TreeId::new([17, 25], 19), Default::default());
        let mut tx = tree.transaction();
        let child = tx.create(NodeSpec::new(NodeContent::Box));
        let spinner = Arc::new(periodic);
        let position =
            |x| style(rectangle(x, 10, 25, 25).into_iter().chain([fill(Color::WHITE), StyleProp::PeriodicMotion(spinner.clone())]));
        tx.change(child, position(400));
        tx.place(tree.node_ref(tree.root()), 0, child);
        let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
        let child = receipt.node(child).unwrap();
        delta.merge(tree.initial_delta());
        let mut engine = engine();
        project(&mut engine, &mut tree, &delta, Duration::ZERO);
        assert!(engine.sample(&tree, viewport(), Duration::from_millis(220)).unwrap().next_deadline().is_none());

        let mut tx = tree.transaction();
        tx.change(tree.node_ref(child), position(40));
        let (_, delta) = tree.apply(tx.finish()).unwrap();
        let now = Duration::from_millis(230);
        project(&mut engine, &mut tree, &delta, now);
        let sample = engine.sample(&tree, viewport(), now).unwrap();
        assert!(sample.next_deadline().is_some_and(|deadline| deadline > now));
        let frame = emit(&sample);
        assert_eq!(frame.view().streams.draws.len(), 1);
        assert!(matches!(frame.view().streams.pass_ops, [PassOp::DrawSpan(_)]));
    }
}

#[test]
fn replacement_geometry_starts_at_the_presented_pose() {
    use octara_core::model::{
        capture::PaintSample,
        identity::FrameStamp,
        motion::{GeometryMatch, affine},
        style::Transform3D,
    };
    use octara_core::tree::Retirement;
    use std::sync::Arc;

    let mut tree = Tree::new(TreeId::new([17, 25], 20), Default::default());
    let mut tx = tree.transaction();
    let key = Arc::new(GeometryMatch { id: "selection", scope: [1, 2] });
    let indicator = |x, transform| {
        style(rectangle(x, 10, 25, 25).into_iter().chain([
            fill(Color::WHITE),
            StyleProp::MatchedGeometry(key.clone()),
            StyleProp::transform_3d(transform),
        ]))
    };
    let old = tx.create(NodeSpec::new(NodeContent::Box));
    let root = tree.node_ref(tree.root());
    tx.change(old, indicator(20, Some(Transform3D::default().translate(7.0, 9.0, 0.0).rotate_z(20.0).scale(0.8, 1.3, 1.0))));
    tx.place(root, 0, old);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let old = receipt.node(old).unwrap();
    delta.merge(tree.initial_delta());
    let mut engine = engine();
    project(&mut engine, &mut tree, &delta, Duration::ZERO);

    let last = engine.sample(&tree, viewport(), Duration::ZERO).unwrap();
    let frame = emit(&last);
    let view = frame.view();
    let departure = view.streams.transforms[view.streams.draws[0].transform_id as usize].m;
    assert!(departure[1] > 0.0);
    let submit = |engine: &mut NativeEngine, tree: &Tree, frame: u64, now| {
        let publication = engine.sample(tree, viewport(), now).unwrap().into_publication();
        let sample = publication.stamp;
        let stamp = FrameStamp {
            tree: sample.tree,
            frame,
            surface_generation: 1,
            device_generation: 1,
            native_rev: sample.native_revision,
            epoch: sample.epoch,
            sample: PaintSample { revision: sample.native_revision, sampled_at: sample.sampled_at },
        };
        assert!(engine.install_submitted(stamp, publication));
    };
    submit(&mut engine, &tree, 1, Duration::ZERO);

    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(old), Retirement::Destroy);
    let next = tx.create(NodeSpec::new(NodeContent::Box));
    let authored = Transform3D::default().translate(42.0, 24.0, 0.0).rotate_z(-25.0).scale(1.5, 0.7, 1.0);
    tx.change(next, indicator(120, Some(authored)));
    tx.place(root, 0, next);
    let (replacement, delta) = tree.apply(tx.finish()).unwrap();
    let middle = replacement.node(next).unwrap();
    let start = Duration::from_millis(200);
    project(&mut engine, &mut tree, &delta, start);
    let matrix_at = |engine: &mut NativeEngine, tree: &Tree, now| {
        let frame = emit(&engine.sample(tree, viewport(), now).unwrap());
        let view = frame.view();
        assert_eq!(view.streams.draws.len(), 1);
        view.streams.transforms[view.streams.draws[0].transform_id as usize].m
    };
    assert_eq!(matrix_at(&mut engine, &tree, start), departure);
    let handoff = start + Duration::from_millis(50);
    let step = Duration::from_micros(50);
    let previous_pose = matrix_at(&mut engine, &tree, handoff - step);
    let moving = matrix_at(&mut engine, &tree, handoff);
    let components = |matrix: [f32; 6]| affine::decompose(matrix.map(f64::from)).unwrap();
    submit(&mut engine, &tree, 2, handoff);
    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(middle), Retirement::Destroy);
    let final_node = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(final_node, indicator(15, None));
    tx.place(root, 0, final_node);
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    project(&mut engine, &mut tree, &delta, handoff);
    assert_eq!(matrix_at(&mut engine, &tree, handoff), moving);
    let after = components(matrix_at(&mut engine, &tree, handoff + step));
    let before = components(previous_pose);
    let at = components(moving);
    for index in [0, 1, 2, 3, 4] {
        let incoming_speed = (at[index] - before[index]) / step.as_secs_f64();
        let outgoing_speed = (after[index] - at[index]) / step.as_secs_f64();
        assert!(incoming_speed.abs() > 0.1, "fixture did not exercise channel {index}");
        assert!(
            (outgoing_speed - incoming_speed).abs() < 0.02 * incoming_speed.abs() + 0.05,
            "channel {index} changed velocity: {incoming_speed} -> {outgoing_speed}",
        );
    }
    assert_eq!(matrix_at(&mut engine, &tree, handoff + Duration::from_secs(1)), [1.0, 0.0, 0.0, 1.0, 15.0, 10.0]);
}
