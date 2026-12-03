#![cfg(feature = "paint")]

use octara_core::model::geometry::{Size, Vec2, WindowViewport};
use octara_core::model::identity::TreeId;
use octara_core::model::scroll::{ActiveScrollTrack, ScrollActivity, ScrollState, ScrollTrack};
use octara_core::model::style::{FlexDirection, Length, Overflow, ScrollbarVisibility, StyleProp};
use octara_core::model::theme::{Color, Fill};
use octara_core::runtime::HostEngine;
use octara_core::tree::tables::AuthoredStyle;
use octara_core::tree::{DirtyMask, NodeChange, NodeContent, NodeSpec, RuntimeOp, ScrollUpdate, Tree, TreeDelta};
use octara_pipeline::NativeEngine;
use octara_render::abi::{MOTION_MOMENTUM, PARAGRAPH_REFLOW, PrimKind, SPATIAL_SCROLL, SolidPayload};

fn style(properties: impl IntoIterator<Item = StyleProp>) -> NodeChange {
    NodeChange::Style(Box::new(AuthoredStyle { base: properties.into_iter().collect(), ..AuthoredStyle::default() }))
}

fn fill(color: Color) -> StyleProp {
    StyleProp::background(Some(Fill::Solid(color.into())))
}

fn viewport() -> WindowViewport {
    WindowViewport { size: Size::new(256.0, 256.0), ..WindowViewport::default() }
}

#[test]
fn editing_one_row_writes_only_its_retained_page_and_rollback_is_atomic() {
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
    let pages = |renderer: &octara_pipeline::GpuProjection| {
        rows.map(|row| {
            let page = renderer.scene.page_order().iter().copied().find(|&id| renderer.page_source(id, 0) == Some(row)).unwrap();
            (page, renderer.scene.page_revision(page))
        })
    };
    let original = native.with_gpu_scene(|projection, _| pages(projection)).unwrap();

    let layout = native.layout_work();
    let compiled = native.paint_metrics().drawings_compiled;
    let old_payload = native.projection().primitives().find(|entry| entry.0 == Some(rows[1])).unwrap().2.words;
    let old_geometry = native.projection().scene.page_geometry_revision();
    let in_flight = native.projection().scene.gpu_read_lease().unwrap();

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(rows[1]), style([StyleProp::Height(24.into()), fill(Color::WHITE)]));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    assert_eq!(delta.dirty_mask(), DirtyMask::PAINT_ONLY);
    assert!(delta.paint_color.contains(&rows[1]));
    native.project(&tree, &delta, viewport(), 0.01).unwrap();
    native.rollback();
    assert_eq!(native.with_gpu_scene(|projection, _| pages(projection)).unwrap(), original);

    native.project(&tree, &delta, viewport(), 0.02).unwrap();
    native.commit(&mut tree, viewport(), std::time::Duration::from_secs_f64(0.02));
    assert_eq!(native.with_gpu_scene(|projection, _| pages(projection)).unwrap(), original);
    assert!(!native.flush_scene_updates(&tree).unwrap());
    drop(in_flight);
    assert!(native.flush_scene_updates(&tree).unwrap());
    assert_eq!(native.layout_work(), layout);
    assert_eq!(native.paint_metrics().drawings_compiled, compiled);
    assert_eq!(native.projection().scene.page_geometry_revision(), old_geometry);
    let mut expected = old_payload;
    expected[4] = u32::MAX;
    assert_eq!(native.projection().primitives().find(|entry| entry.0 == Some(rows[1])).unwrap().2.words, expected);
    native
        .with_gpu_scene(|projection, _| {
            let updated = pages(projection);
            for (index, (after, before)) in updated.into_iter().zip(original).enumerate() {
                assert_eq!(after.0, before.0);
                assert_eq!(after.1 > before.1, index == 1);
            }
            assert!(projection.primitives().any(|(source, header, payload)| {
                source == Some(rows[1]) && header.kind() == Some(PrimKind::SolidOpaque) && SolidPayload::from(*payload).color == u32::MAX
            }));
        })
        .unwrap();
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
        let cost = start.elapsed();
        if frame > 32 {
            elapsed[frame - 33] = cost;
        }
    }
    assert_eq!(native.drawings_compiled(), compiled);
    assert_eq!(native.layout_work(), initial_layout);
    elapsed.sort_unstable();
    let micros = |index: usize| elapsed[index].as_secs_f64() * 1.0e6;
    println!("Retained color patch CPU P50 {:.3} µs, P99 {:.3} µs", micros(elapsed.len() / 2), micros(elapsed.len() * 99 / 100));
}

#[test]
fn scroll_publishes_descriptors_and_keeps_page_bytes_stable() {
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
    tx.change(row, style([StyleProp::Height(300.into()), StyleProp::Shrink(0.0)]));
    tx.place(port, 0, row);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    delta.merge(tree.initial_delta());
    let (port, row) = (receipt.node(port).unwrap(), receipt.node(row).unwrap());

    let mut native = NativeEngine::new(Default::default());
    native.project(&tree, &delta, viewport(), 0.0).unwrap();
    native.commit(&mut tree, viewport(), std::time::Duration::from_secs_f64(0.0));
    let first = native
        .with_gpu_scene(|projection, _| {
            let scroll = projection.scene.scrollbars.iter().find(|bar| bar.scroll_spatial_id == port.index()).unwrap();
            assert!(scroll.content_extent >= 300.0);
            assert_eq!(scroll.viewport_extent, 100.0);
            let paragraph = projection.paragraph_id(row).unwrap() as usize;
            assert!(projection.scene.paragraphs[paragraph].word_count > 0);
            projection.scene.page_order().iter().map(|&page| (page, projection.scene.page_revision(page))).collect::<Vec<_>>()
        })
        .unwrap();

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
        native
            .with_gpu_scene(|projection, _| {
                let spatial = projection.scene.spatial_nodes[port.index() as usize];
                assert_ne!(spatial.flags & SPATIAL_SCROLL, 0);
                assert_eq!(spatial.local_scroll[1], offset.y);
                assert_eq!(projection.scene.tracks[spatial.track_offset_id as usize].kind, MOTION_MOMENTUM);
                assert_eq!(projection.scene.page_order().len(), first.len());
                for (&page, &(original, revision)) in projection.scene.page_order().iter().zip(&first) {
                    assert_eq!(page, original);
                    assert_eq!(projection.scene.page_revision(page), revision);
                }
            })
            .unwrap();
    }

    let revision = native.with_gpu_scene(|_, revision| revision).unwrap();
    native.project(&tree, &TreeDelta::default(), WindowViewport { scale: 2.0, ..viewport() }, 0.9).unwrap();
    native.commit(&mut tree, WindowViewport { scale: 2.0, ..viewport() }, std::time::Duration::from_secs_f64(0.9));
    assert_eq!(native.with_gpu_scene(|_, revision| revision), Some(revision));
}

#[test]
fn anchor_and_selection_are_authored_as_spatial_and_range_descriptors() {
    use octara_core::model::geometry::Placement;
    use octara_core::model::overlay::AnchorTarget;
    use octara_core::tree::NodeFlags;
    use octara_core::tree::transaction::OverlaySpec;
    use octara_render::abi::{ANCHOR_AUTO_FLIP, SPATIAL_ANCHORED};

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
    let text_page = native
        .with_gpu_scene(|projection, _| {
            let spatial = projection.scene.spatial_nodes[floating.index() as usize];
            assert_ne!(spatial.flags & SPATIAL_ANCHORED, 0);
            assert!(projection.scene.anchors.iter().any(|anchor| {
                anchor.target_spatial_id == floating.index()
                    && anchor.anchor_spatial_id == label.index()
                    && anchor.flags & ANCHOR_AUTO_FLIP != 0
            }));
            let page = projection.scene.page_order().iter().copied().find(|&page| projection.page_source(page, 0) == Some(label)).unwrap();
            (page, projection.scene.page_revision(page))
        })
        .unwrap();

    for selection in [Some([(label, 0), (label, 4)]), None] {
        let delta = tree.apply_runtime(RuntimeOp::SetDocSelection { region, selection });
        native.project(&tree, &delta, viewport(), 0.1).unwrap();
        native.commit(&mut tree, viewport(), std::time::Duration::from_secs_f64(0.1));
        native
            .with_gpu_scene(|projection, _| {
                let paragraph = projection.paragraph_id(label).unwrap();
                let range = projection.scene.selections.iter().find(|range| range.paragraph_or_grid_id == paragraph).unwrap();
                assert_ne!(range.output_capacity, 0);
                assert_eq!(range.end_index > range.start_index, selection.is_some());
                assert_eq!(projection.scene.page_revision(text_page.0), text_page.1);
            })
            .unwrap();
    }
}

#[test]
fn oversized_paragraph_keeps_only_overscanned_pages_and_moves_at_band_edges() {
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
    let pages = |scene: &octara_pipeline::GpuProjection| {
        scene
            .scene
            .page_order()
            .iter()
            .filter(|&&page| scene.page_source(page, 0) == Some(label))
            .map(|&page| (page, scene.scene.page_revision(page)))
            .collect::<Vec<_>>()
    };
    let first_byte = |scene: &octara_pipeline::GpuProjection| {
        let paragraph = scene.scene.paragraphs[scene.paragraph_id(label).unwrap() as usize];
        scene.scene.word_spans[paragraph.word_offset as usize].source_end
    };
    let (initial, initial_byte) = engine.with_gpu_scene(|scene, _| (pages(scene), first_byte(scene))).unwrap();
    assert!((1..64).contains(&initial.len()), "expected a small overscan window, got {} pages", initial.len());
    let full_layout = engine.geometry(label).unwrap().rect.h;
    assert!(full_layout > 4_800.0);

    let delta = scroll(&mut tree, 21.0);
    engine.project(&tree, &delta, viewport(), 0.1).unwrap();
    engine.commit(&mut tree, viewport(), std::time::Duration::from_secs_f64(0.1));
    assert_eq!(engine.with_gpu_scene(|scene, _| pages(scene)), Some(initial.clone()));

    let delta = scroll(&mut tree, 4_800.0);
    engine.project(&tree, &delta, viewport(), 0.2).unwrap();
    engine.commit(&mut tree, viewport(), std::time::Duration::from_secs_f64(0.2));
    assert_eq!(engine.geometry(label).unwrap().rect.h, full_layout);
    engine
        .with_gpu_scene(|scene, _| {
            let after = pages(scene);
            assert!((1..64).contains(&after.len()));
            assert_ne!(after, initial);
            assert!(first_byte(scene) > initial_byte);
        })
        .unwrap();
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
    engine
        .with_gpu_scene(|projection, _| {
            let paragraph_id = projection.paragraph_id(label).expect("emitted paragraph");
            let paragraph = projection.scene.paragraphs[paragraph_id as usize];
            assert_eq!(paragraph.flags & PARAGRAPH_REFLOW, 0, "CPU-measured paragraphs must not be reflowed on GPU");
        })
        .unwrap();
}
