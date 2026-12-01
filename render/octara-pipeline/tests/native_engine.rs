#![cfg(feature = "a11y")]

use octara_model::geometry::{Point, Rect, Size, Vec2, WindowViewport};
use octara_model::identity::{NativeId, TreeId};
use octara_model::input::{Button, HostReply, InteractionEvent, Modifiers, PointerId, PointerKind};
use octara_model::motion::{Curve, FlipMode, Motion, Spring};
use octara_model::native::{NativeChange, NativeSlot, TypedNativeProps};
use octara_model::paint::{FrameScene, Item, ScrollPlacements};
use octara_model::scroll::{ActiveScrollTrack, ScrollActivity, ScrollState, ScrollTrack};
use octara_model::semantics::Role;
use octara_model::style::{FlexDirection, Length, Overflow, Position, Radius, ScrollbarVisibility, State, StyleProp, Transform3D, When};
use octara_model::theme::{Color, ColorValue, Fill};
use octara_pipeline::{NativeEngine, NativeEngineConfig, NativePublication, a11y::node_identity};
use octara_runtime::engine::AccessibilityConsumer;
use octara_runtime::{AppRuntime, HandlerEvent, HostEngine, Input, WindowOptions};
use octara_tree::tables::{AuthoredStyle, HandlerKind, SemanticsSlot};
use octara_tree::{NodeChange, NodeContent, NodeFlags, NodeSpec, RetiredNode, Retirement, RuntimeOp, ScrollUpdate, Tree, TreeDelta};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn tree() -> Tree {
    Tree::new(TreeId::new([17, 33], 1), Default::default())
}

fn viewport() -> WindowViewport {
    WindowViewport { size: Size::new(320.0, 240.0), scale: 2.0, safe_area: None, keyboard_inset: 0.0 }
}

fn engine() -> NativeEngine {
    NativeEngine::new(NativeEngineConfig { check_paint_cache: true, check_a11y_cache: true, ..Default::default() })
}

#[test]
fn flip_hit_text_and_accessibility_follow_the_visual_sample() {
    use octara_tree::tables::EditorSlot;

    let style =
        |base: &[StyleProp]| NodeChange::Style(Box::new(AuthoredStyle { base: base.iter().cloned().collect(), ..Default::default() }));
    for mode in [FlipMode::Clip, FlipMode::Scale] {
        let motion = |x: f32, width: f32| {
            style(&[
                StyleProp::Position(Position::Absolute),
                StyleProp::Left(Length::Px(x)),
                StyleProp::Top(Length::Px(20.0)),
                StyleProp::Width(Length::Px(width)),
                StyleProp::Height(Length::Px(40.0)),
                StyleProp::LayoutMotion(Curve::Fade(1.0)),
                StyleProp::FlipMode(mode),
                StyleProp::RadiusTopLeft(Radius::Px(8.0)),
            ])
        };
        let mut tree = tree();
        let mut tx = tree.transaction();
        let moving = tx.create(NodeSpec::new(NodeContent::Box));
        tx.change(moving, motion(10.0, 40.0));
        tx.change(moving, NodeChange::Semantics(Box::new(SemanticsSlot { role: Some(Role::Button), ..Default::default() })));
        let editor = tx.create(NodeSpec::new(NodeContent::TextInput(Box::new(EditorSlot::new("carets")))));
        tx.change(
            editor,
            style(&[
                StyleProp::Position(Position::Absolute),
                StyleProp::Left(Length::Px(50.0)),
                StyleProp::Top(Length::Px(4.0)),
                StyleProp::Width(Length::Px(40.0)),
                StyleProp::Height(Length::Px(32.0)),
            ]),
        );
        tx.place(tree.node_ref(tree.root()), 0, moving);
        tx.place(moving, 0, editor);
        let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
        let [moving, editor] = [moving, editor].map(|node| receipt.node(node).unwrap());
        let mut initial = tree.initial_delta();
        initial.merge(mounted);
        initial.merge(tree.apply_runtime(RuntimeOp::SetFocus { node: Some(editor), visible: true }));
        let mut engine = engine();
        let frames = engine.publication();
        engine.set_accessibility_active(&tree, AccessibilityConsumer::Inspector, true);
        engine.project(&tree, &initial, viewport(), 0.0).unwrap();
        engine.commit();
        let mut tx = tree.transaction();
        tx.change(tree.node_ref(moving), motion(70.0, 100.0));
        let (_, delta) = tree.apply(tx.finish()).unwrap();
        engine.project(&tree, &delta, viewport(), 1.0).unwrap();
        engine.commit();
        let scene = frames.latest().unwrap().scene.clone().unwrap();
        let at = |seconds| Duration::from_secs_f64(seconds);
        let hit = |seconds, point| engine.hit_test_at(&tree, point, at(seconds)).and_then(|target| target.hit.node());
        let transform_at = |now| {
            scene.sample(now).placed_items_unculled_at(2.0).find_map(|item| match item.resolve().as_ref() {
                Item::PushTransform { source, rect, transform } if *source == moving => Some((*rect, *transform)),
                _ => None,
            })
        };
        let (bounds, transform) = transform_at(1.0).unwrap();
        assert_eq!(bounds, Rect::new(70.0, 20.0, 100.0, 40.0));
        assert_eq!(transform.translation, [-60.0, 0.0, 0.0]);
        assert_eq!(hit(1.0, Point::new(14.0, 23.0)), Some(moving));
        assert_ne!(hit(1.0, Point::new(11.0, 21.0)), Some(moving), "the rounded visual corner rejects hits");
        assert_ne!(hit(1.0, Point::new(100.0, 50.0)), Some(moving));
        assert_eq!(hit(2.0, Point::new(100.0, 50.0)), Some(moving));
        assert_ne!(hit(2.0, Point::new(14.0, 23.0)), Some(moving));
        assert!(transform_at(2.0).is_none());

        let active_width = frames
            .snapshot_full()
            .unwrap()
            .nodes
            .into_iter()
            .find_map(|(id, node)| (id == node_identity(moving)).then(|| node.bounds().unwrap().width()))
            .unwrap();
        assert!((active_width - 40.0).abs() < 0.01, "{mode:?}: {active_width}");
        match mode {
            FlipMode::Clip => {
                assert_eq!(transform.scale, [1.0; 3]);
                assert_ne!(hit(1.0, Point::new(62.0, 34.0)), Some(editor));
                assert!(engine.caret_rect(&tree, editor).is_none());
                assert!(engine.text_hit(editor, Point::new(62.0, 34.0)).is_none());
                assert_eq!(hit(1.5, Point::new(92.0, 34.0)), Some(editor));
            }
            FlipMode::Scale => {
                assert_eq!(transform.scale, [0.4, 1.0, 1.0]);
                assert_eq!(hit(1.0, Point::new(32.0, 34.0)), Some(editor));
                let caret = engine.caret_rect(&tree, editor).unwrap();
                assert!((30.0..46.0).contains(&caret.x), "{caret:?}");
                assert!(engine.text_hit(editor, Point::new(caret.x, caret.y + 1.0)).is_some());
            }
        }

        engine.project(&tree, &TreeDelta::default(), viewport(), 2.0).unwrap();
        engine.commit();
        let settled_width = frames
            .snapshot_full()
            .unwrap()
            .nodes
            .into_iter()
            .find_map(|(id, node)| (id == node_identity(moving)).then(|| node.bounds().unwrap().width()))
            .unwrap();
        assert_eq!(settled_width, 100.0);
    }
}

#[test]
fn projected_buttons_deliver_press_positions_in_their_local_plane() {
    fn bounds(x: i32, y: i32, w: i32, h: i32) -> [StyleProp; 5] {
        [
            StyleProp::Position(Position::Absolute),
            StyleProp::Left(x.into()),
            StyleProp::Top(y.into()),
            StyleProp::Width(w.into()),
            StyleProp::Height(h.into()),
        ]
    }

    fn style(props: impl IntoIterator<Item = StyleProp>) -> NodeChange {
        NodeChange::Style(Box::new(AuthoredStyle { base: props.into_iter().collect(), ..Default::default() }))
    }

    fn project(transform: Transform3D, rect: Rect, point: Point) -> Point {
        let matrix = transform.device_matrix(rect, 1.0);
        let [x, y, _, w] = std::array::from_fn(|row| matrix[0][row] * point.x + matrix[1][row] * point.y + matrix[3][row]);
        Point::new(x / w, y / w)
    }

    let shift = Transform3D::default().translate(100.0, 0.0, 0.0);
    let outer_transform = Transform3D::default().perspective(180.0).translate(100.0, 0.0, 0.0).rotate_y(38.0);
    let inner_transform = Transform3D::default().perspective(150.0).translate(22.0, 3.0, 30.0).rotate_x(35.0);
    let pressed = Arc::new(Mutex::new(Vec::new()));
    let mut app = AppRuntime::with_namespace([6, 2], |_, _| Box::new(engine()));
    let events = pressed.clone();
    let window = app
        .open_window(WindowOptions { viewport: viewport(), ..Default::default() }, move |cx| {
            let button = |cx: &mut octara_runtime::MountCx<'_>, name| {
                let node = cx.create(NodeSpec::new(NodeContent::Box));
                cx.change(node, NodeChange::TestId(Some(name)));
                let events = events.clone();
                cx.on(node, HandlerKind::Press, move |_, event| {
                    if let HandlerEvent::Interaction { local_pos, .. } = event {
                        events.lock().expect("pipeline state").push(*local_pos);
                    }
                });
                node
            };
            let clip = [StyleProp::OverflowX(Overflow::Hidden), StyleProp::OverflowY(Overflow::Hidden)];
            let shifted = button(cx, "shifted".into());
            cx.change(shifted, style(bounds(0, 0, 40, 40).into_iter().chain([StyleProp::transform_3d(Some(shift))])));
            cx.place(cx.root(), 0, shifted);
            let window_clip = cx.create(NodeSpec::new(NodeContent::Box));
            cx.change(window_clip, style(bounds(0, 80, 183, 55).into_iter().chain(clip.iter().cloned())));
            cx.place(cx.root(), 1, window_clip);
            let outer = cx.create(NodeSpec::new(NodeContent::Box));
            cx.change(outer, style(bounds(0, 0, 100, 80).into_iter().chain(clip).chain([StyleProp::transform_3d(Some(outer_transform))])));
            cx.place(window_clip, 0, outer);
            let inner = button(cx, "nested".into());
            cx.change(inner, style(bounds(35, 20, 40, 40).into_iter().chain([StyleProp::transform_3d(Some(inner_transform))])));
            cx.place(outer, 0, inner);
        })
        .unwrap();

    let runtime = app.window(window).unwrap();
    let shifted = runtime.tree().test_ids("shifted")[0];
    let nested = runtime.tree().test_ids("nested")[0];
    let hit = |app: &AppRuntime, point| app.window(window).unwrap().hit_test(point).and_then(|target| target.hit.node());
    assert_eq!(runtime.geometry(shifted).unwrap().rect, Rect::new(0.0, 0.0, 40.0, 40.0));
    assert_eq!(runtime.geometry(nested).unwrap().rect, Rect::new(35.0, 20.0, 40.0, 40.0));
    assert_ne!(hit(&app, Point::new(8.0, 12.0)), Some(shifted));
    assert_eq!(hit(&app, Point::new(108.0, 12.0)), Some(shifted));

    let nested_position = |local: Point| {
        let inner = project(inner_transform, Rect::new(35.0, 100.0, 40.0, 40.0), Point::new(35.0 + local.x, 100.0 + local.y));
        let screen = project(outer_transform, Rect::new(0.0, 80.0, 100.0, 80.0), inner);
        (inner, screen)
    };
    let (_, nested_hit) = nested_position(Point::new(4.0, 8.0));
    let (inner, outside_window_clip) = nested_position(Point::new(18.0, 33.0));
    assert!(inner.x < 100.0 && outside_window_clip.y >= 135.0);
    let (inner, outside_layer_clip) = nested_position(Point::new(39.0, 8.0));
    assert!(inner.x >= 100.0 && Rect::new(0.0, 80.0, 183.0, 55.0).contains(outside_layer_clip));
    assert_eq!(hit(&app, nested_hit), Some(nested));
    assert_ne!(hit(&app, outside_window_clip), Some(nested));
    assert_ne!(hit(&app, outside_layer_clip), Some(nested));
    assert_ne!(hit(&app, Point::new(39.0, 108.0)), Some(nested));

    for pos in [Point::new(8.0, 12.0), Point::new(108.0, 12.0), nested_hit, outside_window_clip, outside_layer_clip] {
        let target = app.window(window).unwrap().hit_test(pos);
        if let Some(target) = target {
            app.dispatch(
                window,
                Input::Interaction(InteractionEvent::PointerDown {
                    id: PointerId(1),
                    kind: PointerKind::Mouse,
                    target,
                    pos,
                    button: Button::Primary,
                    mods: Modifiers::empty(),
                }),
            )
            .unwrap();
            app.dispatch(
                window,
                Input::Interaction(InteractionEvent::PointerUp { id: PointerId(1), target: Some(target), pos, mods: Modifiers::empty() }),
            )
            .unwrap();
        }
    }
    let pressed = pressed.lock().expect("pipeline state");
    assert_eq!(pressed.len(), 2);
    assert_eq!(pressed[0], Some(Point::new(8.0, 12.0)));
    let local = pressed[1].unwrap();
    assert!((local.x - 4.0).abs() < 0.001 && (local.y - 8.0).abs() < 0.001, "nested local point: {local:?}");
}

#[test]
fn event_timestamp_inverts_flip_and_perspective_scopes_for_the_same_node() {
    use octara_model::telemetry::FrameBackend;

    let mut tree = tree();
    let authored = Transform3D::default().perspective(190.0).rotate_y(35.0).translate(7.0, 0.0, 18.0);
    let style = |rect: Rect, curve| {
        NodeChange::Style(Box::new(AuthoredStyle {
            base: [
                StyleProp::Position(Position::Absolute),
                StyleProp::Left(Length::Px(rect.x)),
                StyleProp::Top(Length::Px(rect.y)),
                StyleProp::Width(Length::Px(rect.w)),
                StyleProp::Height(Length::Px(rect.h)),
                StyleProp::LayoutMotion(curve),
                StyleProp::FlipMode(FlipMode::Scale),
                StyleProp::transform_3d(Some(authored)),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        }))
    };
    let fade = Curve::Fade(1.0);
    let first = Rect::new(15.0, 50.0, 40.0, 40.0);
    let last = Rect::new(105.0, 50.0, 100.0, 40.0);
    let mut tx = tree.transaction();
    let node = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(node, style(first, fade));
    tx.place(tree.node_ref(tree.root()), 0, node);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    let node = receipt.node(node).unwrap();
    let mut initial = tree.initial_delta();
    initial.merge(mounted);
    let mut engine = engine().with_telemetry_backend(FrameBackend::NativeMetal);
    engine.set_frame_interval(Duration::from_millis(8));
    engine.project(&tree, &initial, viewport(), 0.0).unwrap();
    engine.commit();
    let mut tx = tree.transaction();
    tx.change(tree.node_ref(node), style(last, fade));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    let feedback = engine.project(&tree, &delta, viewport(), 1.0).unwrap();
    assert_eq!(feedback.next_deadline, Some(Duration::from_secs(2)));
    engine.commit();

    let screen_point = |target: Rect, sample: Rect, local: Point| {
        let matrix = authored.device_matrix(target, 1.0);
        let source = Point::new(target.x + local.x, target.y + local.y);
        let [x, y, _, w] = std::array::from_fn(|i| matrix[0][i] * source.x + matrix[1][i] * source.y + matrix[3][i]);
        Point::new(sample.x + (x / w - target.x) * (sample.w / target.w), sample.y + (y / w - target.y) * (sample.h / target.h))
    };
    let screen = screen_point(last, Rect::new(60.0, 50.0, 70.0, 40.0), Point::new(20.0, 12.0));
    let timestamp = Duration::from_millis(1500);
    assert_eq!(engine.hit_test_at(&tree, screen, timestamp).and_then(|hit| hit.hit.node()), Some(node));
    assert_ne!(engine.hit_test_at(&tree, screen, Duration::from_secs(2)).and_then(|hit| hit.hit.node()), Some(node));
    engine.set_interaction_time(timestamp);
    let local = engine.interaction_local_point(node, screen).unwrap();
    assert!((local.x - 20.0).abs() < 0.001 && (local.y - 12.0).abs() < 0.001, "{local:?}");

    let spring = Spring::REFLOW;
    let target = Rect::new(40.0, 85.0, 70.0, 66.0);
    let mut tx = tree.transaction();
    tx.change(tree.node_ref(node), style(target, spring.into()));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    let feedback = engine.project(&tree, &delta, viewport(), 3.0).unwrap();
    let rest = feedback.next_deadline.unwrap();
    engine.commit();
    let omega = std::f64::consts::TAU / f64::from(spring.duration);
    for ms in [0, 14, 38, 71, 104, 159, 214] {
        let elapsed = Duration::from_millis(ms);
        let timestamp = Duration::from_secs(3) + elapsed;
        assert!(timestamp < rest, "{timestamp:?} must sample active motion");
        let t = omega * elapsed.as_secs_f64();
        let offset = ((1.0 + t) * (-t).exp()) as f32;
        let sample_axis = |from, to| to + (from - to) * offset;
        let sample = Rect::new(
            sample_axis(last.x, target.x),
            sample_axis(last.y, target.y),
            sample_axis(last.w, target.w),
            sample_axis(last.h, target.h),
        );
        engine.set_interaction_time(timestamp);
        for x in [-0.2, 0.05, 0.25, 0.5, 0.75, 0.95, 1.2] {
            for y in [-0.15, 0.1, 0.5, 0.9, 1.15] {
                let local = Point::new(target.w * x, target.h * y);
                let screen = screen_point(target, sample, local);
                let expected = (0.0..1.0).contains(&x) && (0.0..1.0).contains(&y);
                let hit = engine.hit_test_at(&tree, screen, timestamp).and_then(|hit| hit.hit.node()) == Some(node);
                assert_eq!(hit, expected, "{ms} ms, local {local:?}, screen {screen:?}");
                if expected {
                    let inverse = engine.interaction_local_point(node, screen).unwrap();
                    assert!(
                        (inverse.x - local.x).abs() < 0.001 && (inverse.y - local.y).abs() < 0.001,
                        "{ms} ms: {inverse:?} vs {local:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn paint_only_transform_changes_stage_and_rollback_projected_hits() {
    let mut tree = tree();
    let style = |transform| {
        NodeChange::Style(Box::new(AuthoredStyle {
            base: [
                StyleProp::Position(Position::Absolute),
                StyleProp::Width(40.into()),
                StyleProp::Height(40.into()),
                StyleProp::transform_3d(transform),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        }))
    };
    let mut tx = tree.transaction();
    let node = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(node, style(Some(Transform3D::default().translate(100.0, 0.0, 0.0))));
    tx.place(tree.node_ref(tree.root()), 0, node);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    let node = receipt.node(node).unwrap();
    let mut initial = tree.initial_delta();
    initial.merge(mounted);
    let mut engine = NativeEngine::new(NativeEngineConfig { check_layout_cache: true, ..Default::default() });
    engine.project(&tree, &initial, viewport(), 0.0).unwrap();
    engine.commit();
    let hits_node =
        |engine: &NativeEngine, tree: &Tree, x| engine.hit_test(tree, Point::new(x, 10.0)).and_then(|hit| hit.hit.node()) == Some(node);
    assert!(hits_node(&engine, &tree, 110.0));

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(node), style(None));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    assert!(delta.layout_dirty.is_empty());
    engine.project(&tree, &delta, viewport(), 1.0).unwrap();
    assert!(hits_node(&engine, &tree, 10.0));
    assert!(!hits_node(&engine, &tree, 110.0));
    engine.rollback();
    assert!(!hits_node(&engine, &tree, 10.0));
    assert!(hits_node(&engine, &tree, 110.0));

    engine.project(&tree, &delta, viewport(), 2.0).unwrap();
    engine.commit();
    assert!(hits_node(&engine, &tree, 10.0));
    assert!(!hits_node(&engine, &tree, 110.0));
}

#[test]
fn projected_controls_use_the_rendered_scroll_placement_for_local_points() {
    let mut tree = tree();
    let style =
        |base: Vec<StyleProp>| NodeChange::Style(Box::new(AuthoredStyle { base: base.into_iter().collect(), ..Default::default() }));
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    let button = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(
        port,
        style(vec![
            StyleProp::Position(Position::Relative),
            StyleProp::Width(60.into()),
            StyleProp::Height(40.into()),
            StyleProp::OverflowY(Overflow::Scroll),
        ]),
    );
    tx.change(
        button,
        style(vec![
            StyleProp::Position(Position::Absolute),
            StyleProp::Left(4.into()),
            StyleProp::Top(20.into()),
            StyleProp::Width(40.into()),
            StyleProp::Height(40.into()),
            StyleProp::transform_3d(Some(Transform3D::default().translate(10.0, 0.0, 0.0))),
        ]),
    );
    tx.place(tree.node_ref(tree.root()), 0, port);
    tx.place(port, 0, button);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    let [port, button] = [port, button].map(|node| receipt.node(node).unwrap());
    let mut initial = tree.initial_delta();
    initial.merge(mounted);
    let mut engine = engine();
    engine.project(&tree, &initial, viewport(), 0.0).unwrap();
    engine.commit();

    let delta = tree.apply_runtime(RuntimeOp::UpdateScroll { node: port, update: ScrollUpdate::Request { target: Vec2::new(0.0, 0.3) } });
    engine.project(&tree, &delta, viewport(), 1.0).unwrap();
    engine.commit();
    let pos = Point::new(20.0, 19.6);
    assert_eq!(engine.hit_test(&tree, pos).and_then(|hit| hit.hit.node()), Some(button));
    let local = engine.interaction_local_point(button, pos).unwrap();
    assert_eq!(local.x, 6.0);
    assert!((local.y - 0.1).abs() < 0.001, "local point: {local:?}");
}

#[test]
fn scroll_tracks_share_drawings_and_sample_thumbs_through_the_earliest_horizon() {
    let mut tree = tree();
    let mut tx = tree.transaction();
    let style =
        |props: &[StyleProp]| NodeChange::Style(Box::new(AuthoredStyle { base: props.iter().cloned().collect(), ..Default::default() }));
    let ports = [0, 100].map(|left| {
        let port = tx.create(NodeSpec::new(NodeContent::Box));
        tx.change(
            port,
            style(&[
                StyleProp::Position(Position::Absolute),
                StyleProp::Left(left.into()),
                StyleProp::Top(0.into()),
                StyleProp::Width(60.into()),
                StyleProp::Height(40.into()),
                StyleProp::OverflowX(Overflow::Scroll),
                StyleProp::OverflowY(Overflow::Scroll),
                StyleProp::Scrollbar(if left == 0 { ScrollbarVisibility::Auto } else { ScrollbarVisibility::Always }),
            ]),
        );
        let child = tx.create(NodeSpec::new(NodeContent::Box));
        tx.change(child, style(&[StyleProp::Width(100.into()), StyleProp::Height(100.into()), StyleProp::Shrink(0.0)]));
        tx.place(port, 0, child);
        tx.place(tree.node_ref(tree.root()), 0, port);
        (port, child)
    });
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let [(fling, _), (bounce, row)] = ports.map(|(port, child)| (receipt.node(port).unwrap(), receipt.node(child).unwrap()));
    delta.merge(tree.initial_delta());
    let decay = ScrollTrack::Decay { origin: Vec2::new(10.0, 20.0), velocity: Vec2::new(100.0, 200.0), rate_per_ms: 0.998, start_s: 1.0 };
    let rebound = ScrollTrack::Spring {
        origin: Vec2::new(-8.0, -9.8),
        target: Vec2::default(),
        velocity: Vec2::default(),
        params: Spring::SETTLE,
        start_s: 1.0,
    };
    delta.merge(tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: fling,
        update: ScrollUpdate::Motion {
            state: ScrollState {
                offset: Vec2::new(10.0, 20.0),
                velocity: Vec2::new(100.0, 200.0),
                activity: ScrollActivity::Momentum,
                ..ScrollState::default()
            },
            track: Some(ActiveScrollTrack { track: decay, horizon_time: 1.2 }),
        },
    }));
    delta.merge(tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: bounce,
        update: ScrollUpdate::Motion {
            state: ScrollState {
                offset: Vec2::default(),
                overscroll: Vec2::new(-8.0, -9.8),
                activity: ScrollActivity::Rebounding,
                ..ScrollState::default()
            },
            track: Some(ActiveScrollTrack { track: rebound, horizon_time: 1.3 }),
        },
    }));

    let mut engine = engine();
    let feedback = engine.project(&tree, &delta, viewport(), 1.0).unwrap();
    assert!(engine.samples_scroll_tracks());
    assert!(feedback.updates.is_empty());
    assert!(feedback.next_deadline.is_none());
    let first = engine.commit().draw.unwrap();
    let publication = engine.publication();
    let scene = publication.latest().unwrap().scene.clone().unwrap();
    assert_eq!(scene.scroll_horizon(), Some(1.2));
    assert!(scene.continuously_animated(1.19));
    assert!(!scene.continuously_animated(1.2));
    assert_eq!(engine.geometry(row).unwrap().rect.y, 0.0);
    assert_eq!(engine.interaction_bounds(row).unwrap().y, 9.8);
    assert_ne!(engine.hit_test(&tree, Point::new(110.0, 9.9)).and_then(|hit| hit.hit.node()), Some(row));
    assert_eq!(engine.hit_test(&tree, Point::new(110.0, 10.0)).and_then(|hit| hit.hit.node()), Some(row));
    let timestamp = 1.08;
    let threshold = (rebound.sample(timestamp).0.y * -2.0).round() / 2.0;
    let hit_at = |y| engine.hit_test_at(&tree, Point::new(110.0, y), Duration::from_secs_f64(timestamp)).and_then(|hit| hit.hit.node());
    assert_ne!(hit_at(threshold - 0.01), Some(row));
    assert_eq!(hit_at(threshold), Some(row));

    let fling_base = first.scrolls.get(fling).unwrap();
    let work = (engine.layout_work(), engine.text_work(), engine.paint_metrics());
    for time in [1.04, 1.08, 1.12] {
        let sample = scene.sample(time);
        assert!(std::sync::Arc::ptr_eq(&first.chunks, &sample.chunks));
        let fling = sample.scrolls.get(fling).unwrap();
        let (offset, _) = decay.sample(time);
        assert_eq!(fling.offset, Vec2::new(-offset.x, -offset.y));
        for (axis, (start, current)) in fling_base.scrollbars.iter().zip(&fling.scrollbars).enumerate() {
            let (start, current) = (start.as_ref().unwrap(), current.as_ref().unwrap());
            assert!(std::sync::Arc::ptr_eq(&start.parts, &current.parts));
            let expected = if axis == 0 { start.offset.y * offset.y / 20.0 } else { start.offset.x * offset.x / 10.0 };
            assert!((current.offset.x + current.offset.y - expected).abs() < 1e-5);
        }
        let bounce = sample.scrolls.get(bounce).unwrap();
        let (offset, _) = rebound.sample(time);
        assert_eq!(bounce.offset, Vec2::new(-offset.x, -offset.y));
        assert!(bounce.scrollbars.iter().flatten().all(|bar| bar.offset == Vec2::default()));
    }
    assert_eq!(scene.sample(1.2), scene.sample(3.0));
    assert_eq!((engine.layout_work(), engine.text_work(), engine.paint_metrics()), work);
    assert_eq!(publication.latest().unwrap().number, 1);

    let delta = tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: fling,
        update: ScrollUpdate::Motion { state: ScrollState { offset: Vec2::new(20.0, 40.0), ..ScrollState::default() }, track: None },
    });
    engine.project(&tree, &delta, viewport(), 1.2).unwrap();
    engine.rollback();
    assert!(std::sync::Arc::ptr_eq(publication.latest().unwrap().scene.as_ref().unwrap(), &scene));
    engine.project(&tree, &delta, viewport(), 1.2).unwrap();
    engine.commit();
    assert_eq!(publication.latest().unwrap().scene.as_ref().unwrap().scroll_horizon(), Some(1.3));
}

#[test]
fn multiline_editor_scroll_samples_move_text_inside_a_fixed_clip() {
    use octara_tree::tables::EditorSlot;

    let mut tree = tree();
    let mut tx = tree.transaction();
    let mut edit = EditorSlot::new("One\nTwo\nThree\nFour\nFive\nSix");
    edit.multiline = true;
    let editor = tx.create(NodeSpec::new(NodeContent::TextInput(Box::new(edit))));
    tx.change(
        editor,
        NodeChange::Style(Box::new(AuthoredStyle {
            base: [StyleProp::Width(160.into()), StyleProp::Height(40.into()), StyleProp::OverflowY(Overflow::Scroll)]
                .into_iter()
                .collect(),
            ..Default::default()
        })),
    );
    tx.place(tree.node_ref(tree.root()), 0, editor);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let editor = receipt.node(editor).unwrap();
    delta.merge(tree.initial_delta());
    delta.merge(tree.apply_runtime(RuntimeOp::SetFocus { node: Some(editor), visible: false }));
    let track = ScrollTrack::Decay { origin: Vec2::default(), velocity: Vec2::new(0.0, 160.0), rate_per_ms: 0.998, start_s: 1.0 };
    delta.merge(tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: editor,
        update: ScrollUpdate::Motion {
            state: ScrollState {
                offset: Vec2::default(),
                velocity: Vec2::new(0.0, 160.0),
                activity: ScrollActivity::Momentum,
                ..ScrollState::default()
            },
            track: Some(ActiveScrollTrack { track, horizon_time: 1.3 }),
        },
    }));

    let mut engine = engine();
    engine.project(&tree, &delta, viewport(), 1.0).unwrap();
    let first = engine.commit().draw.unwrap();
    let scene = engine.publication().latest().unwrap().scene.clone().unwrap();
    let glyph_placement = |draw: &FrameScene| {
        let placed = draw.placed_items().find(|placed| matches!(placed.item, Item::Glyphs(run) if run.source == editor)).unwrap();
        assert_eq!(placed.spatial_id, ScrollPlacements::text_spatial_id(editor));
        placed.spatial_offset
    };
    let clips = |draw: &FrameScene| {
        draw.items()
            .into_iter()
            .filter_map(|item| match item {
                Item::PushClip { source, rect, .. } if source == editor => Some(rect),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let sampled = scene.sample(1.1);
    let (offset, _) = track.sample(1.1);
    assert!(!first.chunks.is_empty());
    assert!(std::sync::Arc::ptr_eq(&first.chunks, &sampled.chunks));
    assert_eq!(glyph_placement(&first), Vec2::default());
    assert_eq!(glyph_placement(&sampled), Vec2::new(-offset.x, -offset.y));
    assert!(!clips(&first).is_empty());
    assert_eq!(clips(&first), clips(&sampled));
    let initial_y = engine.text_geometry(&tree, editor).unwrap().origin.y;
    let before = engine.paint_metrics();

    let delta = tree.apply_runtime(RuntimeOp::UpdateScroll {
        node: editor,
        update: ScrollUpdate::Motion { state: ScrollState { offset, ..ScrollState::default() }, track: None },
    });
    engine.project(&tree, &delta, viewport(), 1.1).unwrap();
    let reconciled = engine.commit().draw.unwrap();
    assert_eq!(glyph_placement(&reconciled), glyph_placement(&sampled));
    assert_eq!(engine.text_geometry(&tree, editor).unwrap().origin.y, initial_y - offset.y);
    assert_eq!(engine.paint_metrics().drawings_compiled, before.drawings_compiled);
}

#[test]
fn ancestor_clipping_leaves_the_original_rounded_child_clip_in_place() {
    let mut tree = tree();
    let mut tx = tree.transaction();
    let outer = tx.create(NodeSpec::new(NodeContent::Box));
    let rounded = tx.create(NodeSpec::new(NodeContent::Box));
    let leaf = tx.create(NodeSpec::new(NodeContent::Box));
    let style =
        |props: &[StyleProp]| NodeChange::Style(Box::new(AuthoredStyle { base: props.iter().cloned().collect(), ..Default::default() }));
    let clip = [StyleProp::OverflowX(Overflow::Hidden), StyleProp::OverflowY(Overflow::Hidden)];
    let [clip_x, clip_y] = clip.clone();
    tx.change(outer, style(&[StyleProp::Width(40.into()), StyleProp::Height(40.into()), clip_x, clip_y]));
    let [clip_x, clip_y] = clip;
    tx.change(
        rounded,
        style(&[
            StyleProp::Width(80.into()),
            StyleProp::Height(80.into()),
            StyleProp::Position(Position::Absolute),
            StyleProp::Left((-20).into()),
            StyleProp::Top((-20).into()),
            StyleProp::RadiusTopLeft(Radius::Px(20.0)),
            clip_x,
            clip_y,
        ]),
    );
    tx.change(
        leaf,
        style(&[StyleProp::Width(80.into()), StyleProp::Height(80.into()), StyleProp::background(Some(Fill::Solid(Color::BLACK.into())))]),
    );
    tx.place(tree.node_ref(tree.root()), 0, outer);
    tx.place(outer, 0, rounded);
    tx.place(rounded, 0, leaf);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    let [rounded, leaf] = [rounded, leaf].map(|node| receipt.node(node).unwrap());
    let mut initial = tree.initial_delta();
    initial.merge(mounted);
    let mut engine = engine();
    engine.project(&tree, &initial, viewport(), 0.0).unwrap();
    let draw = engine.commit().draw.unwrap();
    assert!(draw.items().contains(&Item::PushClip {
        source: rounded,
        rect: Rect::new(-20.0, -20.0, 80.0, 80.0),
        radius: [20.0, 0.0, 0.0, 0.0]
    }));
    assert_eq!(engine.hit_test(&tree, Point::new(2.0, 2.0)).and_then(|target| target.hit.node()), Some(leaf));
}

#[test]
fn changing_a_single_z_index_reorders_the_retained_scene_and_hit_test() {
    let mut tree = tree();
    let mut tx = tree.transaction();
    let root = tree.node_ref(tree.root());
    let box_style = |z_index| AuthoredStyle {
        base: [
            StyleProp::Position(Position::Absolute),
            StyleProp::Width(40.into()),
            StyleProp::Height(40.into()),
            StyleProp::background(Some(Fill::Solid(Color::BLACK.into()))),
            StyleProp::ZIndex(z_index),
        ]
        .into_iter()
        .collect(),
        overrides: [(When::State(State::SELECTED), vec![StyleProp::ZIndex(20)])].into_iter().collect(),
        ..Default::default()
    };
    let nodes: Vec<_> = (0..32)
        .map(|index| {
            let node = tx.create(NodeSpec::new(NodeContent::Box));
            tx.change(node, NodeChange::Style(Box::new(box_style(if index == 0 { 10 } else { 0 }))));
            tx.place(root, index, node);
            node
        })
        .collect();
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    let first = receipt.node(nodes[0]).unwrap();
    let second = receipt.node(nodes[1]).unwrap();
    let mut initial = tree.initial_delta();
    initial.merge(mounted);
    let mut engine = engine();
    let assert_order = |engine: &mut NativeEngine, tree: &Tree, delta: &TreeDelta, now, front| {
        engine.project(tree, delta, viewport(), now).unwrap();
        let draw = engine.commit().draw.unwrap();
        assert_eq!(draw.quads().last().unwrap().source, front);
        assert_eq!(engine.hit_test(tree, Point::new(5.0, 5.0)).and_then(|target| target.hit.node()), Some(front));
    };
    assert_order(&mut engine, &tree, &initial, 0.0, first);
    let delta = tree.apply_runtime(RuntimeOp::SetState { node: second, state: State::SELECTED, on: true });
    assert!(!delta.topology_dirty.contains(&tree.root()));
    assert_order(&mut engine, &tree, &delta, 1.0, second);
    let delta = tree.apply_runtime(RuntimeOp::SetState { node: second, state: State::SELECTED, on: false });
    assert_order(&mut engine, &tree, &delta, 2.0, first);
}

#[test]
fn pointer_events_skip_only_the_node_and_preserve_focus_and_accessibility() {
    let mut tree = tree();
    let mut tx = tree.transaction();
    let back = tx.create(NodeSpec::new(NodeContent::Box));
    let front = tx.create(NodeSpec::new(NodeContent::Box));
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    let bounds = [
        StyleProp::Position(Position::Absolute),
        StyleProp::Top(Length::Px(0.0)),
        StyleProp::Left(Length::Px(0.0)),
        StyleProp::Width(Length::Px(80.0)),
        StyleProp::Height(Length::Px(80.0)),
    ];
    tx.change(back, NodeChange::Style(Box::new(AuthoredStyle { base: bounds.iter().cloned().collect(), ..Default::default() })));
    tx.change(
        front,
        NodeChange::Style(Box::new(AuthoredStyle {
            base: bounds.into_iter().collect(),
            overrides: [(When::State(State::SELECTED), vec![StyleProp::PointerEvents(true)])].into_iter().collect(),
            ..Default::default()
        })),
    );
    tx.change(front, NodeChange::Flags(NodeFlags::POINTER_EVENTS_NONE | NodeFlags::FOCUSABLE));
    tx.change(front, NodeChange::Semantics(Box::new(SemanticsSlot { role: Some(Role::Button), ..Default::default() })));
    tx.change(
        child,
        NodeChange::Style(Box::new(AuthoredStyle {
            base: [StyleProp::Width(Length::Px(20.0)), StyleProp::Height(Length::Px(20.0))].into_iter().collect(),
            ..Default::default()
        })),
    );
    tx.place(tree.node_ref(tree.root()), 0, back);
    tx.place(tree.node_ref(tree.overlay_root()), 0, front);
    tx.place(front, 0, child);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    let [back, front, child] = [back, front, child].map(|node| receipt.node(node).unwrap());
    let mut initial = tree.initial_delta();
    initial.merge(mounted);
    initial.merge(tree.apply_runtime(RuntimeOp::SetFocus { node: Some(front), visible: true }));
    assert_eq!(tree.focus(), Some(front));

    let mut engine = engine();
    let frames = engine.publication();
    engine.project(&tree, &initial, viewport(), 0.0).unwrap();
    engine.commit();
    engine.set_accessibility_active(&tree, AccessibilityConsumer::Inspector, true);
    let hit = |engine: &NativeEngine, tree: &Tree, point| engine.hit_test(tree, point).and_then(|target| target.hit.node());
    assert_eq!(hit(&engine, &tree, Point::new(40.0, 40.0)), Some(back));
    assert_eq!(hit(&engine, &tree, Point::new(5.0, 5.0)), Some(child));
    assert_eq!(frames.accessibility_node(node_identity(front)), Some(front));
    assert_eq!(frames.snapshot_full().unwrap().focus, node_identity(front));

    let delta = tree.apply_runtime(RuntimeOp::SetState { node: front, state: State::SELECTED, on: true });
    assert!(!tree.node(front).unwrap().flags.contains(NodeFlags::POINTER_EVENTS_NONE));
    assert!(delta.paint_dirty.contains(&child));
    assert!(delta.layout_dirty.is_empty());
    engine.project(&tree, &delta, viewport(), 1.0).unwrap();
    engine.commit();
    assert_eq!(hit(&engine, &tree, Point::new(40.0, 40.0)), Some(front));

    let delta = tree.apply_runtime(RuntimeOp::SetState { node: front, state: State::SELECTED, on: false });
    assert!(tree.node(front).unwrap().flags.contains(NodeFlags::POINTER_EVENTS_NONE));
    engine.project(&tree, &delta, viewport(), 2.0).unwrap();
    engine.commit();
    assert_eq!(hit(&engine, &tree, Point::new(40.0, 40.0)), Some(back));
    assert_eq!(tree.focus(), Some(front));
    assert_eq!(frames.accessibility_node(node_identity(front)), Some(front));
    assert_eq!(frames.snapshot_full().unwrap().focus, node_identity(front));
}

#[test]
fn native_host_preserves_island_changes_when_a_frame_is_skipped() {
    let mut tree = tree();
    let mut initial = tree.initial_delta();
    let mut tx = tree.transaction();
    let web = tx.create(NodeSpec::new(NodeContent::Native { kind: "test.view", slot: NativeSlot::Underlay }));
    tx.place(tree.node_ref(tree.root()), 0, web);
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    initial.merge(mounted);
    let web = receipt.node(web).unwrap();
    let id = NativeId::from(web);

    let publication = NativePublication::for_window_host();
    let mut engine = NativeEngine::with_publication(NativeEngineConfig::default(), publication.clone());
    engine.project(&tree, &initial, viewport(), 0.0).unwrap();
    let draw = engine.commit().draw.unwrap();
    let pending = publication.latest().unwrap();
    assert!(pending.native_changes.is_empty());
    assert!(pending.measurements.is_empty());
    assert!(!draw.items().iter().any(|item| matches!(item, Item::Native { source, .. } if *source == web)));

    let initial_props = TypedNativeProps::new("initial page", None);
    let mut tx = tree.transaction();
    tx.change(tree.node_ref(web), NodeChange::NativeProps(initial_props.clone()));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 1.0).unwrap();
    engine.commit();
    let mounted = publication.latest().unwrap();
    let [request] = mounted.measurements.as_slice() else { panic!("expected one native measurement") };
    assert_eq!(request.ticket.node, web);
    assert_eq!(request.props.as_ref(), Some(&initial_props));

    let props = TypedNativeProps::new("new page", None);
    let mut tx = tree.transaction();
    tx.change(tree.node_ref(web), NodeChange::NativeProps(props.clone()));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    let next_viewport = WindowViewport { scale: 3.0, ..viewport() };
    engine.project(&tree, &delta, next_viewport, 2.0).unwrap();
    engine.commit();

    let latest = publication.latest().unwrap();
    assert!(!latest.native_changes.iter().any(|change| matches!(change, NativeChange::Create { .. })));
    let received = publication.take_native_changes();
    assert!(matches!(received.first(), Some(NativeChange::Create { id: created, kind, slot: NativeSlot::Underlay, props })
            if *created == id && kind == "test.view" && *props == initial_props));
    assert!(received.contains(&NativeChange::Update { id, props }));
    assert!(publication.take_native_changes().is_empty());
}

fn tinted(opacity: f32) -> NodeChange {
    tinted_with_fade(opacity, 0.2)
}

fn tinted_with_fade(opacity: f32, duration: f32) -> NodeChange {
    NodeChange::Style(Box::new(AuthoredStyle {
        base: [
            StyleProp::Width(Length::Px(96.0)),
            StyleProp::Height(Length::Px(32.0)),
            StyleProp::background(Some(Fill::Solid(ColorValue::Color(Color::new([0.1, 0.4, 0.8, 1.0]))))),
            StyleProp::Opacity(opacity),
            StyleProp::motion(Motion { opacity: Curve::Fade(duration), ..Motion::NONE }),
        ]
        .into_iter()
        .collect(),
        ..Default::default()
    }))
}

#[test]
fn nested_exit_paints_the_longer_child_after_the_parent_finishes() {
    for reduced_motion in [false, true] {
        let mut tree = tree();
        let mut initial = tree.initial_delta();
        let mut tx = tree.transaction();
        let parent = tx.create(NodeSpec::new(NodeContent::Box));
        let child = tx.create(NodeSpec::new(NodeContent::Box));
        tx.change(parent, tinted_with_fade(1.0, 0.1));
        tx.change(child, tinted_with_fade(1.0, 0.4));
        tx.place(tree.node_ref(tree.root()), 0, parent);
        tx.place(parent, 0, child);
        let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
        let [parent, child] = [parent, child].map(|node| receipt.node(node).unwrap());
        initial.merge(mounted);

        let mut engine = NativeEngine::new(NativeEngineConfig { reduced_motion, check_paint_cache: true, ..Default::default() });
        engine.project(&tree, &initial, viewport(), 0.0).unwrap();
        engine.commit();

        let mut tx = tree.transaction();
        tx.retire(tree.node_ref(parent), Retirement::VisibleExit);
        let (_, delta) = tree.apply(tx.finish()).unwrap();
        let [parent_exit, child_exit] = [parent, child].map(|node| tree.pending_exit(node).unwrap());
        let closing = engine.project(&tree, &delta, viewport(), 0.0).unwrap();
        assert!(!tree.contains_target(tree.guard(child)));
        let closing_draw = engine.commit().draw.unwrap();
        if reduced_motion {
            assert_eq!(closing.replies, [HostReply::ExitFinished(parent_exit), HostReply::ExitFinished(child_exit)]);
            assert!(closing.next_deadline.is_none());
            assert!(!closing_draw.quads().any(|quad| [parent, child].contains(&quad.source)));
        } else {
            assert!(closing.replies.is_empty());
            assert_eq!(closing_draw.quads().filter(|quad| quad.source == child).count(), 1);
            let feedback = engine.project(&tree, &TreeDelta::default(), viewport(), 0.2).unwrap();
            assert_eq!(feedback.replies, [HostReply::ExitFinished(parent_exit)]);
            assert!(feedback.next_deadline.is_some());
            let remaining = engine.commit().draw.unwrap();
            assert!(remaining.quads().any(|quad| quad.source == child));
            assert!(!remaining.quads().any(|quad| quad.source == parent));
            assert!(tree.apply_runtime(RuntimeOp::FinishExit(parent_exit)).is_empty());
            assert!(tree.node(parent).is_some());
            let done = engine.project(&tree, &TreeDelta::default(), viewport(), 0.5).unwrap();
            assert_eq!(done.replies, [HostReply::ExitFinished(child_exit)]);
        }
        tree.apply_runtime(RuntimeOp::FinishExit(parent_exit));
        tree.apply_runtime(RuntimeOp::FinishExit(child_exit));
        assert!(tree.node(parent).is_none());
        assert!(tree.node(child).is_none());
    }
}

#[test]
fn reuses_local_drawings_and_emits_only_changed_accessibility_entries() {
    let mut tree = tree();
    let mut initial = tree.initial_delta();
    let mut tx = tree.transaction();
    let first = tx.create(NodeSpec::new(NodeContent::Text("first".into())));
    let second = tx.create(NodeSpec::new(NodeContent::Text("second".into())));
    tx.place(tree.node_ref(tree.root()), 0, first);
    tx.place(tree.node_ref(tree.root()), 1, second);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let first = receipt.node(first).unwrap();
    let second = receipt.node(second).unwrap();
    initial.merge(delta);

    let mut engine = engine();
    let frames = engine.publication();
    engine.project(&tree, &initial, viewport(), 0.0).unwrap();
    let draw = engine.commit().draw.unwrap();
    let start = engine.drawings_compiled();
    assert_eq!(draw.glyph_runs().count(), 2);
    assert!(frames.latest().unwrap().accessibility.is_none());
    engine.set_accessibility_active(&tree, AccessibilityConsumer::Inspector, true);
    let first_access = frames.snapshot_full().unwrap();
    assert!(first_access.tree.is_some());
    assert!(first_access.nodes.len() >= 5);

    engine.project(&tree, &TreeDelta::default(), viewport(), 0.05).unwrap();
    let after = engine.commit().draw.unwrap();
    assert_eq!(draw, after);
    assert_eq!(engine.drawings_compiled(), start);
    assert!(frames.latest().unwrap().accessibility.is_none());

    let mut change = tree.transaction();
    change.change(tree.node_ref(second), NodeChange::Text("SECOND".into()));
    let (_, delta) = tree.apply(change.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.1).unwrap();
    engine.commit();
    let frame = frames.latest().unwrap();
    let update = frame.accessibility.as_ref().unwrap();
    assert!(!update.nodes.is_empty());
    assert!(update.nodes.len() < frames.snapshot_full().unwrap().nodes.len());
    assert_eq!(frames.accessibility_node(node_identity(first)), Some(first));
    assert!(engine.text_hit(first, Point::new(1.0, 2.0)).is_some());
    assert!(engine.drawings_compiled() <= start + 2);
}

#[test]
fn accessibility_stays_dormant_then_scroll_updates_only_the_container() {
    let mut tree = tree();
    let mut tx = tree.transaction();
    let panel = tx.create(NodeSpec::new(NodeContent::Box));
    let style =
        |props: &[StyleProp]| NodeChange::Style(Box::new(AuthoredStyle { base: props.iter().cloned().collect(), ..Default::default() }));
    tx.change(
        panel,
        style(&[
            StyleProp::Width(200.into()),
            StyleProp::Height(100.into()),
            StyleProp::Direction(FlexDirection::Column),
            StyleProp::OverflowY(Overflow::Scroll),
        ]),
    );
    tx.place(tree.node_ref(tree.root()), 0, panel);
    let rows: Vec<_> = (0..144)
        .map(|index| {
            let row = tx.create(NodeSpec::new(NodeContent::Text(format!("Row {index}").into())));
            tx.change(row, style(&[StyleProp::Height(22.into()), StyleProp::Shrink(0.0), StyleProp::OverflowY(Overflow::Hidden)]));
            tx.place(panel, index, row);
            row
        })
        .collect();
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    let panel = receipt.node(panel).unwrap();
    let row = receipt.node(rows[3]).unwrap();
    let mut initial = tree.initial_delta();
    initial.merge(mounted);
    let frames = NativePublication::for_window_host();
    let mut engine = NativeEngine::with_publication(NativeEngineConfig::default(), frames.clone());
    engine.project(&tree, &initial, viewport(), 0.0).unwrap();
    engine.commit();

    let scroll = |tree: &mut Tree, engine: &mut NativeEngine, offset, time| {
        let delta = tree.apply_runtime(RuntimeOp::UpdateScroll {
            node: panel,
            update: ScrollUpdate::Resolve { offset: Vec2::new(0.0, offset), clamped: false },
        });
        engine.project(tree, &delta, viewport(), time).unwrap();
        engine.commit();
    };
    scroll(&mut tree, &mut engine, 5.3, 0.01);
    assert_eq!(frames.accessibility_work(), Default::default());
    assert!(frames.snapshot_full().is_none());
    assert!(frames.latest().unwrap().accessibility.is_none());

    engine.set_accessibility_active(&tree, AccessibilityConsumer::Platform, true);
    let initial_work = frames.accessibility_work();
    let snapshot = frames.snapshot_full().unwrap();
    assert!(snapshot.nodes.len() > 288);
    assert!(initial_work.nodes_built > 144);
    let initial_number = frames.latest().unwrap().number;
    let lookup = |id| snapshot.nodes.iter().find(|(key, _)| *key == id).unwrap().1.clone();
    let panel_node = lookup(node_identity(panel));
    assert_eq!(panel_node.scroll_y(), Some(f64::from(5.3_f32)));
    let row_node = lookup(node_identity(row));
    let run_node = lookup(row_node.children()[0]);
    let root_transform = *lookup(node_identity(tree.root())).transform().unwrap();
    let initial_panel_rect = (root_transform * *panel_node.transform().unwrap()).transform_rect_bbox(panel_node.bounds().unwrap());
    let row_transform = *row_node.transform().unwrap();
    let run_transform = *run_node.transform().unwrap();

    for (index, offset) in [12.37, 37.3, 9.85].into_iter().enumerate() {
        let work = frames.accessibility_work();
        scroll(&mut tree, &mut engine, offset, 0.02 + index as f64 * 0.01);
        let updated_work = frames.accessibility_work();
        assert_eq!(updated_work.nodes_built, initial_work.nodes_built);
        assert_eq!(updated_work.geometry_updates - work.geometry_updates, 1);
        assert_eq!(updated_work.candidates - work.candidates, 1);
        let frame = frames.latest().unwrap();
        assert_eq!(frame.number, initial_number + index as u64 + 1);
        let update = frame.accessibility.as_ref().unwrap();
        let [(key, new_panel)] = update.nodes.as_slice() else { panic!("expected only the scroller") };
        assert_eq!(*key, node_identity(panel));
        assert_eq!(new_panel.scroll_y(), Some(f64::from(offset)));
        let panel_transform = root_transform * *new_panel.transform().unwrap();
        assert_eq!(panel_transform.transform_rect_bbox(new_panel.bounds().unwrap()), initial_panel_rect);
        let row_bounds = (panel_transform * row_transform).transform_rect_bbox(row_node.bounds().unwrap());
        let layout_bounds = engine.interaction_bounds(row).unwrap();
        assert!((row_bounds.y0 - f64::from(layout_bounds.y * viewport().scale)).abs() < 0.001);
        let run_bounds = (panel_transform * row_transform * run_transform).transform_rect_bbox(run_node.bounds().unwrap());
        let text = engine.text_geometry(&tree, row).unwrap();
        let line = text.lines[0].rect;
        assert!((run_bounds.y0 - f64::from((text.origin.y + line.y) * viewport().scale)).abs() < 0.001);
        assert!((run_bounds.height() - f64::from(line.h * viewport().scale)).abs() < 0.001);
    }

    let pending = frames.take_accessibility_updates();
    assert_eq!(pending.len(), 3);
    for (index, (version, update)) in pending.into_iter().enumerate() {
        assert_eq!(version, initial_number + index as u64 + 1);
        assert_eq!(update.nodes[0].0, node_identity(panel));
    }
    engine.set_accessibility_active(&tree, AccessibilityConsumer::Platform, false);
    let work = frames.accessibility_work();
    scroll(&mut tree, &mut engine, 21.25, 0.1);
    assert_eq!(frames.accessibility_work(), work);
    assert!(frames.snapshot_full().is_none());
}

#[test]
fn paint_tracks_sample_at_presentation_time_and_exit_finishes_at_rest() {
    let mut tree = tree();
    let mut initial = tree.initial_delta();
    let mut tx = tree.transaction();
    let handle = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(handle, tinted(1.0));
    tx.place(tree.node_ref(tree.root()), 0, handle);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let node = receipt.node(handle).unwrap();
    initial.merge(delta);

    let mut engine = engine();
    let frames = engine.publication();
    engine.project(&tree, &initial, viewport(), 0.0).unwrap();
    engine.commit();

    let mut opacity = tree.transaction();
    opacity.change(tree.node_ref(node), tinted(0.4));
    let (_, delta) = tree.apply(opacity.finish()).unwrap();
    engine.set_frame_interval(Duration::from_millis(7));
    let feedback = engine.project(&tree, &delta, viewport(), 0.5).unwrap();
    assert_eq!(feedback.next_deadline, Some(Duration::from_millis(507)));
    engine.commit();
    let frame = frames.latest().unwrap();
    let scene = frame.scene.as_ref().expect("opacity is animated");
    let layer = scene
        .sample(0.6)
        .items()
        .into_iter()
        .find_map(|item| match item {
            Item::PushLayer { source, opacity } if source == node => Some(opacity),
            _ => None,
        })
        .unwrap();
    assert!(layer > 0.4 && layer < 1.0);

    let mut retire = tree.transaction();
    retire.retire(tree.node_ref(node), Retirement::VisibleExit);
    let (_, delta) = tree.apply(retire.finish()).unwrap();
    let ticket = tree.pending_exit(node).unwrap();
    assert!(matches!(delta.retired.as_slice(), [RetiredNode::Exiting { .. }]));
    let animating = engine.project(&tree, &delta, viewport(), 0.9).unwrap();
    assert!(animating.replies.is_empty());
    assert!(engine.commit().draw.unwrap().quads().any(|quad| quad.source == node));
    let complete = engine.project(&tree, &TreeDelta::default(), viewport(), 1.2).unwrap();
    assert_eq!(complete.replies, [HostReply::ExitFinished(ticket)]);
    assert!(tree.apply_runtime(RuntimeOp::FinishExit(ticket)).retired.contains(&RetiredNode::Destroyed(node)));
}

#[test]
fn reduced_motion_finishes_in_flight_paint_without_a_tree_change() {
    let mut tree = tree();
    let mut initial = tree.initial_delta();
    let mut tx = tree.transaction();
    let handle = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(handle, tinted(1.0));
    tx.place(tree.node_ref(tree.root()), 0, handle);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let node = receipt.node(handle).unwrap();
    initial.merge(delta);
    let mut engine = engine();
    engine.project(&tree, &initial, viewport(), 0.0).unwrap();
    engine.commit();

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(node), tinted(0.4));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    assert!(engine.project(&tree, &delta, viewport(), 0.5).unwrap().next_deadline.is_some());
    engine.commit();

    engine.set_reduced_motion(true);
    assert!(engine.project(&tree, &TreeDelta::default(), viewport(), 0.51).unwrap().next_deadline.is_none());
    let draw = engine.commit().draw.unwrap();
    assert!(draw.items().into_iter().any(|item| matches!(item, Item::PushLayer { source, opacity } if source == node && opacity == 0.4)));
}

#[test]
fn text_reveal_samples_the_same_glyphs_without_reflow() {
    use octara_model::motion::{TextReveal, TextRevealKind};

    let mut tree = tree();
    let mut tx = tree.transaction();
    let text = tx.create(NodeSpec::new(NodeContent::Text("AéZ".into())));
    let reveal = TextReveal::new(TextRevealKind::Fade { duration_secs: 1.0 }, 3, false);
    tx.change(text, NodeChange::TextReveal(Some(reveal)));
    tx.place(tree.node_ref(tree.root()), 0, text);
    let (receipt, created) = tree.apply(tx.finish()).unwrap();
    let node = receipt.node(text).unwrap();
    let mut initial = tree.initial_delta();
    initial.merge(created);
    let mut engine = engine();
    let alpha = |draw: &octara_model::paint::FrameScene| {
        draw.glyph_runs()
            .flat_map(|run| run.placed_colored().map(|(glyph, color)| (glyph.source_end, color.components[3])).collect::<Vec<_>>())
            .collect::<Vec<_>>()
    };

    assert!(engine.project(&tree, &initial, viewport(), 0.0).unwrap().next_deadline.is_some());
    let first = engine.commit().draw.unwrap();
    assert_eq!(alpha(&first), [(1, 0.0), (3, 0.0), (4, 0.0)]);
    let scene = engine.publication().latest().unwrap().scene.clone().unwrap();
    let layout = engine.layout_work().computes;
    let shaped = engine.text_work();
    let drawings = engine.drawings_compiled();
    let sample = scene.sample(0.5);
    assert_eq!(alpha(&sample), [(1, 0.5), (3, 0.5), (4, 0.0)]);
    assert_eq!(scene.sample(0.5).items(), sample.items());

    engine.project(&tree, &TreeDelta::default(), viewport(), 0.5).unwrap();
    assert_eq!(engine.commit().draw.unwrap().items(), sample.items());
    assert_eq!(engine.layout_work().computes, layout);
    assert_eq!(engine.text_work(), shaped);
    assert_eq!(engine.drawings_compiled(), drawings);
    assert_eq!(alpha(&scene.sample(1.0)), [(1, 1.0), (3, 1.0), (4, 0.0)]);

    engine.set_reduced_motion(true);
    assert!(engine.project(&tree, &TreeDelta::default(), viewport(), 0.5).unwrap().next_deadline.is_none());
    assert_eq!(alpha(&engine.commit().draw.unwrap()), [(1, 1.0), (3, 1.0), (4, 1.0)]);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(node), NodeChange::TextReveal(Some(TextReveal { visible_bytes: 1, allow_reduced_motion: true, ..reveal })));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    assert!(engine.project(&tree, &delta, viewport(), 0.5).unwrap().next_deadline.is_some());
    assert_eq!(alpha(&engine.commit().draw.unwrap()), [(1, 1.0), (3, 0.0), (4, 0.0)]);
}

#[test]
fn overlays_follow_editor_caret_and_selection_in_the_same_projection() {
    use octara_model::geometry::Placement;
    use octara_model::input::EditorEvent;
    use octara_model::overlay::AnchorTarget;
    use octara_tree::editor::{EditorAction, EditorSession, EditorSlot};
    use octara_tree::transaction::OverlaySpec;

    let mut tree = tree();
    let mut tx = tree.transaction();
    let editor = tx.create(NodeSpec::new(NodeContent::TextInput(Box::new(EditorSlot::new("Aé word")))));
    tx.change(editor, NodeChange::Flags(NodeFlags::AUTOFOCUS | NodeFlags::FOCUSABLE));
    tx.change(
        editor,
        NodeChange::Style(Box::new(AuthoredStyle {
            base: [StyleProp::Width(160.into()), StyleProp::Height(32.into())].into_iter().collect(),
            ..Default::default()
        })),
    );
    tx.place(tree.node_ref(tree.root()), 0, editor);

    let placement = Placement { fit: false, margin: 0.0, ..Placement::BELOW };
    let caret_popup = tx.create(NodeSpec::new(NodeContent::Box));
    let selection_popup = tx.create(NodeSpec::new(NodeContent::Box));
    for (index, (popup, target)) in
        [(caret_popup, AnchorTarget::EditorCaret(editor.into())), (selection_popup, AnchorTarget::TextSelection(editor.into()))]
            .into_iter()
            .enumerate()
    {
        tx.change(
            popup,
            NodeChange::Style(Box::new(AuthoredStyle {
                base: [StyleProp::Width(48.into()), StyleProp::Height(20.into())].into_iter().collect(),
                ..Default::default()
            })),
        );
        tx.change(popup, NodeChange::Overlay(OverlaySpec { target: Some((target, placement)), ..Default::default() }));
        tx.place(tree.node_ref(tree.overlay_root()), index, popup);
    }
    let (receipt, created) = tree.apply(tx.finish()).unwrap();
    let [editor, caret_popup, selection_popup] = [editor, caret_popup, selection_popup].map(|node| receipt.node(node).unwrap());
    let mut initial = tree.initial_delta();
    initial.merge(created);
    let mut engine = engine();
    let feedback = engine.project(&tree, &initial, viewport(), 0.0).unwrap();
    engine.commit();

    let caret = engine.caret_rect(&tree, editor).unwrap();
    let expected = placement.place(caret, Size::new(48.0, 20.0), viewport().safe_bounds());
    assert!(feedback.updates.iter().any(|op| matches!(op,
        RuntimeOp::SetPlacement { node, placed: Some(placed) } if *node == caret_popup && *placed == expected
    )));
    assert!(engine.interaction_bounds(selection_popup).is_none());

    let mut delta = TreeDelta::default();
    for update in feedback.updates {
        delta.merge(tree.apply_runtime(update));
    }
    let session = EditorSession::active(&tree).unwrap();
    let event = EditorEvent::Select { session: session.id(), expected_rev: session.editor().document_rev(), selection: (0, 3) };
    let EditorAction::Apply(update) = session.route(event).unwrap() else { panic!("expected selection update") };
    delta.merge(tree.apply_runtime(RuntimeOp::EditorApply { node: editor, update }));
    engine.project(&tree, &delta, viewport(), 0.1).unwrap();
    engine.commit();
    let selection = engine.selection_rect(&tree, editor).unwrap();
    let moved = engine.caret_rect(&tree, editor).unwrap();
    assert!(moved.x > caret.x);
    assert!(selection.w > 0.0);
    let expected = placement.place(selection, Size::new(48.0, 20.0), viewport().safe_bounds());
    assert_eq!(engine.interaction_bounds(selection_popup), Some(Rect::new(expected.x, expected.y, 48.0, 20.0)));
}

#[test]
fn theme_token_changes_only_recompile_dependent_drawings() {
    use octara_model::theme::{ColorToken, Theme, rgb};

    let mut tree = tree();
    let mut tx = tree.transaction();
    let root = tree.node_ref(tree.root());
    let mut accent = None;
    for index in 0..16 {
        let node = tx.create(NodeSpec::new(NodeContent::Box));
        let fill = if index == 0 { ColorToken::Accent.into() } else { Color::BLACK.into() };
        let base = [StyleProp::Height(8.into()), StyleProp::background(Some(fill))].into_iter().collect();
        tx.change(node, NodeChange::Style(Box::new(AuthoredStyle { base, ..Default::default() })));
        tx.place(root, index, node);
        if index == 0 {
            accent = Some(node);
        }
    }
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    let accent = receipt.node(accent.unwrap()).unwrap();
    let mut initial = tree.initial_delta();
    initial.merge(mounted);
    let mut engine = engine();
    engine.project(&tree, &initial, viewport(), 0.0).unwrap();
    engine.commit();
    let before = engine.paint_metrics();

    let new_color = rgb(0x225566);
    let delta = tree.apply_runtime(RuntimeOp::ThemeChanged(Box::new(Theme::default().color(ColorToken::Accent, new_color))));
    engine.project(&tree, &delta, viewport(), 1.0).unwrap();
    let draw = engine.commit().draw.unwrap();
    assert!(draw.quads().any(|quad| quad.source == accent && quad.fill == Some(new_color)));
    let after = engine.paint_metrics();
    // The window root also refreshes its theme-facing projection.
    assert_eq!(after.draw_keys_evaluated - before.draw_keys_evaluated, 2);
}
