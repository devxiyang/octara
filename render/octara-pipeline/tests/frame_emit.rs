#![cfg(feature = "paint")]

use octara_core::model::geometry::{Size, Vec2, WindowViewport};
use octara_core::model::identity::TreeId;
use octara_core::model::scroll::{ActiveScrollTrack, ScrollActivity, ScrollState, ScrollTrack};
use octara_core::model::style::{FlexDirection, Length, Overflow, ScrollbarVisibility, StyleProp};
use octara_core::model::theme::{Color, Fill};
use octara_core::runtime::HostEngine;
use octara_core::tree::tables::AuthoredStyle;
use octara_core::tree::{DirtyMask, NodeChange, NodeContent, NodeSpec, RuntimeOp, ScrollUpdate, Tree, TreeDelta};
use octara_pipeline::{DrawRole, NativeEngine, ObservedFrame};
use std::time::Duration;

fn style(properties: impl IntoIterator<Item = StyleProp>) -> NodeChange {
    NodeChange::Style(Box::new(AuthoredStyle { base: properties.into_iter().collect(), ..AuthoredStyle::default() }))
}

fn fill(color: Color) -> StyleProp {
    StyleProp::background(Some(Fill::Solid(color.into())))
}

fn viewport() -> WindowViewport {
    WindowViewport { size: Size::new(256.0, 256.0), ..WindowViewport::default() }
}

fn observe(engine: &mut NativeEngine, tree: &Tree) -> ObservedFrame {
    let frame = engine.latest().unwrap();
    engine.sample(tree, frame.viewport.clone(), frame.sampled_at).unwrap().observe().unwrap()
}

#[test]
fn editing_one_row_recompiles_only_its_retained_paint_and_rollback_is_atomic() {
    let mut tree = Tree::new(TreeId::new([3, 17], 1), Default::default());
    let mut tx = tree.transaction();
    let root = tree.node_ref(tree.root());
    let rows = std::array::from_fn::<_, 4, _>(|index| {
        let node = tx.create(NodeSpec::new(NodeContent::Box));
        tx.change(node, style([StyleProp::Height(24.into()), fill(Color::BLACK)]));
        tx.place(root, index, node);
        node
    });
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    delta.merge(tree.initial_delta());
    let rows = rows.map(|node| receipt.node(node).unwrap());

    let mut native = NativeEngine::new(Default::default());
    native.project(&tree, &delta, viewport(), 0.0).unwrap();
    native.commit(&mut tree, viewport(), std::time::Duration::from_secs_f64(0.0));
    let original = observe(&mut native, &tree);
    let layout = native.layout_work();
    let compiled = native.drawings_compiled();

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(rows[1]), style([StyleProp::Height(24.into()), fill(Color::WHITE)]));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    assert_eq!(delta.dirty_mask(), DirtyMask::PAINT_ONLY);
    assert!(delta.paint_color.contains(&rows[1]));
    native.project(&tree, &delta, viewport(), 0.01).unwrap();
    native.rollback();
    assert_eq!(observe(&mut native, &tree).draws, original.draws);

    native.project(&tree, &delta, viewport(), 0.02).unwrap();
    native.commit(&mut tree, viewport(), Duration::from_secs_f64(0.02));
    let actual = observe(&mut native, &tree);
    assert_eq!(native.layout_work(), layout);
    assert_eq!(native.drawings_compiled(), compiled + 1);
    let mut expected = original.draws;
    let recolored = expected.iter_mut().find(|draw| draw.node == Some(rows[1])).unwrap();
    recolored.item.color = octara_render::frame::pack_half4([1.0; 4]);
    recolored.item.payload[3..5].copy_from_slice(&recolored.item.color);
    assert_eq!(actual.draws, expected);
}

#[test]
#[ignore = "run in release on the M4 benchmark host"]
fn measure_retained_color_patch() {
    use std::time::{Duration, Instant};

    let mut tree = Tree::new(TreeId::new([3, 17], 9), Default::default());
    let mut tx = tree.transaction();
    let node = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(node, style([StyleProp::Height(24.into()), fill(Color::BLACK)]));
    tx.place(tree.node_ref(tree.root()), 0, node);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    delta.merge(tree.initial_delta());
    let node = receipt.node(node).unwrap();

    let mut native = NativeEngine::new(Default::default());
    native.project(&tree, &delta, viewport(), 0.0).unwrap();
    native.commit(&mut tree, viewport(), Duration::ZERO);
    let _ = observe(&mut native, &tree);
    let compiled = native.drawings_compiled();
    let initial_layout = native.layout_work();
    let mut elapsed = [Duration::ZERO; 512];
    for frame in 1..=544 {
        let mut tx = tree.transaction();
        let color = if frame % 2 == 0 { Color::BLACK } else { Color::WHITE };
        tx.change(tree.node_ref(node), style([StyleProp::Height(24.into()), fill(color)]));
        let (_, delta) = tree.apply(tx.finish()).unwrap();
        assert_eq!(delta.dirty_mask(), DirtyMask::PAINT_ONLY);
        let at = Duration::from_millis(frame as u64);
        let start = Instant::now();
        native.project(&tree, &delta, viewport(), at.as_secs_f64()).unwrap();
        native.commit(&mut tree, viewport(), at);
        let observed = observe(&mut native, &tree);
        std::hint::black_box(observed);
        let cost = start.elapsed();
        if frame > 32 {
            elapsed[frame - 33] = cost;
        }
    }
    assert_eq!(native.drawings_compiled(), compiled + 544);
    assert_eq!(native.layout_work(), initial_layout);
    elapsed.sort_unstable();
    let micros = |index: usize| elapsed[index].as_secs_f64() * 1.0e6;
    println!("Retained color patch CPU P50 {:.3} µs, P99 {:.3} µs", micros(elapsed.len() / 2), micros(elapsed.len() * 99 / 100));
}

#[test]
fn scroll_samples_tracks_and_keeps_local_text_warm() {
    let mut tree = Tree::new(TreeId::new([3, 17], 2), Default::default());
    let mut tx = tree.transaction();
    let root = tree.node_ref(tree.root());
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(
        port,
        style([
            StyleProp::Width(150.into()),
            StyleProp::Height(100.into()),
            StyleProp::OverflowY(Overflow::Scroll),
            StyleProp::Direction(FlexDirection::Column),
            StyleProp::Scrollbar(ScrollbarVisibility::Always),
        ]),
    );
    tx.place(root, 0, port);
    let row = tx.create(NodeSpec::new(NodeContent::Text("a short shaped paragraph".into())));
    tx.change(row, style([StyleProp::Height(300.into()), StyleProp::Shrink(0.0), fill(Color::BLACK)]));
    tx.place(port, 0, row);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    delta.merge(tree.initial_delta());
    let (port, row) = (receipt.node(port).unwrap(), receipt.node(row).unwrap());

    let mut native = NativeEngine::new(Default::default());
    native.project(&tree, &delta, viewport(), 0.0).unwrap();
    native.commit(&mut tree, viewport(), std::time::Duration::from_secs_f64(0.0));
    let first = observe(&mut native, &tree);
    assert!(first.draws_for(row).any(|draw| draw.glyph_baseline().is_some()));
    assert!(first.draws_for(port).any(|draw| matches!(draw.role, DrawRole::Scrollbar(_))));
    let shapes_built = native.text_work().shapes_built;
    let compiled = native.drawings_compiled();

    let track = ScrollTrack::Decay { origin: Vec2::new(0.0, 40.0), velocity: Vec2::new(0.0, 50.0), rate_per_ms: 0.998, start_s: 0.5 };
    for index in 0..5 {
        let now = 0.5 + f64::from(index) * 0.05;
        let offset = track.sample(now).0;
        let delta = tree.apply_runtime(RuntimeOp::UpdateScroll {
            node: port,
            update: ScrollUpdate::Motion {
                state: ScrollState { offset, activity: ScrollActivity::Momentum, ..ScrollState::default() },
                track: Some(ActiveScrollTrack { track, horizon_time: 1.0 }),
            },
        });
        native.project(&tree, &delta, viewport(), now).unwrap();
        native.commit(&mut tree, viewport(), std::time::Duration::from_secs_f64(now));
        let frame = observe(&mut native, &tree);
        let draw = frame.draws_for(row).find(|draw| draw.role == DrawRole::Quad).unwrap();
        assert_eq!(draw.bounds().y, -offset.y.round());
        assert_eq!(draw.local_bounds().h, 300.0);
        assert!(frame.draws_for(port).any(|draw| matches!(draw.role, DrawRole::Scrollbar(_))));
        assert_eq!(native.text_work().shapes_built, shapes_built);
        assert_eq!(native.drawings_compiled(), compiled);
    }

    let scale = WindowViewport { scale: 2.0, ..viewport() };
    native.project(&tree, &TreeDelta::default(), scale.clone(), 0.9).unwrap();
    native.commit(&mut tree, scale, Duration::from_secs_f64(0.9));
    assert_eq!(observe(&mut native, &tree).view().header.scale, 2.0);
    assert_eq!(native.text_work().shapes_built, shapes_built);
}

#[test]
fn anchor_and_selection_follow_the_same_sampled_geometry() {
    use octara_core::model::geometry::Placement;
    use octara_core::model::overlay::AnchorTarget;
    use octara_core::tree::NodeFlags;
    use octara_core::tree::transaction::OverlaySpec;

    let mut tree = Tree::new(TreeId::new([3, 17], 3), Default::default());
    let mut tx = tree.transaction();
    let region = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(region, NodeChange::Flags(NodeFlags::SELECT_REGION));
    tx.place(tree.node_ref(tree.root()), 0, region);
    let label = tx.create(NodeSpec::new(NodeContent::Text("text for the persistent range".into())));
    tx.place(region, 0, label);
    let floating = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(floating, style([StyleProp::Width(24.into()), StyleProp::Height(15.into()), fill(Color::BLACK)]));
    tx.change(
        floating,
        NodeChange::Overlay(OverlaySpec { target: Some((AnchorTarget::Node(label.into()), Placement::BELOW)), ..OverlaySpec::default() }),
    );
    tx.place(tree.node_ref(tree.overlay_root()), 0, floating);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    delta.merge(tree.initial_delta());
    let (region, label, floating) = (receipt.node(region).unwrap(), receipt.node(label).unwrap(), receipt.node(floating).unwrap());

    let mut native = NativeEngine::new(Default::default());
    native.project(&tree, &delta, viewport(), 0.0).unwrap();
    native.commit(&mut tree, viewport(), std::time::Duration::from_secs_f64(0.0));
    let frame = observe(&mut native, &tree);
    assert!(frame.draws_for(floating).any(|draw| draw.role == DrawRole::Quad));
    let shape_count = native.text_work().shapes_built;

    for selection in [Some([(label, 0), (label, 4)]), None] {
        let delta = tree.apply_runtime(RuntimeOp::SetDocSelection { region, selection });
        native.project(&tree, &delta, viewport(), 0.1).unwrap();
        native.commit(&mut tree, viewport(), Duration::from_secs_f64(0.1));
        let sample = native.sample(&tree, viewport(), Duration::from_secs_f64(0.1)).unwrap();
        assert_eq!(sample.selection(label).is_some(), selection.is_some());
        let frame = sample.observe().unwrap();
        assert_eq!(frame.draws_for(label).any(|draw| draw.role == DrawRole::Quad), selection.is_some());
        assert_eq!(native.text_work().shapes_built, shape_count);
    }
}

#[test]
fn oversized_paragraph_keeps_only_overscanned_lines_and_moves_at_band_edges() {
    let mut tree = Tree::new(TreeId::new([3, 17], 4), Default::default());
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(
        port,
        style([
            StyleProp::Width(200.into()),
            StyleProp::Height(120.into()),
            StyleProp::OverflowY(Overflow::Scroll),
            StyleProp::Direction(FlexDirection::Column),
        ]),
    );
    tx.place(tree.node_ref(tree.root()), 0, port);
    let text = "A long paragraph keeps its complete text geometry while the scene emits visible glyphs. ".repeat(512);
    let label = tx.create(NodeSpec::new(NodeContent::Text(text.into())));
    tx.change(label, style([StyleProp::Shrink(0.0)]));
    tx.place(port, 0, label);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    delta.merge(tree.initial_delta());
    let (port, label) = (receipt.node(port).unwrap(), receipt.node(label).unwrap());
    let scroll = |tree: &mut Tree, y| {
        tree.apply_runtime(RuntimeOp::UpdateScroll {
            node: port,
            update: ScrollUpdate::Resolve { offset: Vec2::new(0.0, y), clamped: false },
        })
    };
    delta.merge(scroll(&mut tree, 20.0));

    let mut engine = NativeEngine::new(Default::default());
    engine.project(&tree, &delta, viewport(), 0.0).unwrap();
    engine.commit(&mut tree, viewport(), std::time::Duration::from_secs_f64(0.0));
    let observe_band = |engine: &mut NativeEngine, tree: &Tree, at: Duration| {
        let sample = engine.sample(tree, viewport(), at).unwrap();
        let lines = sample.retained_text_lines(label).unwrap();
        let frame = sample.observe().unwrap();
        let glyphs: Vec<_> = frame
            .draws_for(label)
            .filter_map(|draw| match draw.role {
                DrawRole::Glyph { source_end, .. } => Some(source_end),
                _ => None,
            })
            .collect();
        assert!((1..2_000).contains(&glyphs.len()));
        (lines, glyphs[0])
    };
    let (initial, initial_byte) = observe_band(&mut engine, &tree, Duration::ZERO);
    let full_layout = engine.geometry(label).unwrap().rect.h;
    assert!(full_layout > 4_800.0);
    let shape_count = engine.text_work().shapes_built;

    let delta = scroll(&mut tree, 21.0);
    engine.project(&tree, &delta, viewport(), 0.1).unwrap();
    engine.commit(&mut tree, viewport(), Duration::from_secs_f64(0.1));
    assert_eq!(observe_band(&mut engine, &tree, Duration::from_secs_f64(0.1)).0, initial);

    let delta = scroll(&mut tree, 4_800.0);
    engine.project(&tree, &delta, viewport(), 0.2).unwrap();
    engine.commit(&mut tree, viewport(), Duration::from_secs_f64(0.2));
    assert_eq!(engine.geometry(label).unwrap().rect.h, full_layout);
    let (after, first_byte) = observe_band(&mut engine, &tree, Duration::from_secs_f64(0.2));
    assert!(after.start > initial.start && first_byte > initial_byte);
    assert_eq!(engine.text_work().shapes_built, shape_count);
}

#[test]
fn taffy_measured_paragraphs_keep_cpu_layout_as_single_source_of_truth() {
    let mut tree = Tree::new(TreeId::new([9, 18], 5), Default::default());
    let mut tx = tree.transaction();
    let bubble = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(bubble, style([StyleProp::MaxWidth(Length::Pct(0.7))]));
    tx.place(tree.node_ref(tree.root()), 0, bubble);
    let label = tx.create(NodeSpec::new(NodeContent::Text("Give me the final verification checklist before we merge to ui.".into())));
    tx.place(bubble, 0, label);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    delta.merge(tree.initial_delta());
    let label = receipt.node(label).unwrap();

    let mut engine = NativeEngine::new(Default::default());
    engine.project(&tree, &delta, viewport(), 0.0).unwrap();
    engine.commit(&mut tree, viewport(), std::time::Duration::ZERO);
    let sample = engine.sample(&tree, viewport(), Duration::ZERO).unwrap();
    let geometry = sample.text_geometry(label).unwrap();
    assert!(geometry.lines.len() > 1);
    let frame = sample.observe().unwrap();
    for draw in frame.draws_for(label) {
        if let DrawRole::Glyph { source_end, .. } = draw.role {
            let y = draw.glyph_baseline().unwrap().y - geometry.origin.y;
            assert!(geometry.lines.iter().any(|line| {
                line.range.start < source_end && source_end <= line.range.end && line.rect.y <= y && y <= line.rect.bottom()
            }));
        }
    }
}
