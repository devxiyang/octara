#![cfg(feature = "paint")]

use octara_model::geometry::{Size, Vec2, WindowViewport};
use octara_model::identity::TreeId;
use octara_model::scroll::{ActiveScrollTrack, ScrollActivity, ScrollState, ScrollTrack};
use octara_model::style::{FlexDirection, Overflow, ScrollbarVisibility, StyleProp};
use octara_model::theme::{Color, Fill};
use octara_pipeline::NativeEngine;
use octara_render::abi::{MOTION_MOMENTUM, PrimKind, SPATIAL_SCROLL, SolidPayload};
use octara_runtime::HostEngine;
use octara_tree::tables::AuthoredStyle;
use octara_tree::{NodeChange, NodeContent, NodeSpec, RuntimeOp, ScrollUpdate, Tree, TreeDelta};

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
    let publication = native.publication();
    native.project(&tree, &delta, viewport(), 0.0).unwrap();
    native.commit();
    let pages = |renderer: &octara_pipeline::GpuProjection| {
        rows.map(|row| {
            let page = renderer.scene.page_order().iter().copied().find(|&id| renderer.page_source(id, 0) == Some(row)).unwrap();
            (page, renderer.scene.page_revision(page))
        })
    };
    let original = publication.with_gpu_scene(|projection, _| pages(projection)).unwrap();

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(rows[1]), style([StyleProp::Height(24.into()), fill(Color::WHITE)]));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    native.project(&tree, &delta, viewport(), 0.01).unwrap();
    native.rollback();
    assert_eq!(publication.with_gpu_scene(|projection, _| pages(projection)).unwrap(), original);

    native.project(&tree, &delta, viewport(), 0.02).unwrap();
    native.commit();
    publication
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
    let publication = native.publication();
    native.project(&tree, &delta, viewport(), 0.0).unwrap();
    native.commit();
    let first = publication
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
        native.commit();
        publication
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

    let revision = publication.with_gpu_scene(|_, revision| revision).unwrap();
    native.project(&tree, &TreeDelta::default(), WindowViewport { scale: 2.0, ..viewport() }, 0.9).unwrap();
    native.commit();
    assert_eq!(publication.with_gpu_scene(|_, revision| revision), Some(revision));
}

#[test]
fn anchor_and_selection_are_authored_as_spatial_and_range_descriptors() {
    use octara_model::geometry::Placement;
    use octara_model::overlay::AnchorTarget;
    use octara_render::abi::{ANCHOR_AUTO_FLIP, SPATIAL_ANCHORED};
    use octara_tree::NodeFlags;
    use octara_tree::transaction::OverlaySpec;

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
    let publication = native.publication();
    native.project(&tree, &delta, viewport(), 0.0).unwrap();
    native.commit();
    let text_page = publication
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
        native.commit();
        publication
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
    let publication = engine.publication();
    engine.project(&tree, &delta, viewport(), 0.0).unwrap();
    engine.commit();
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
    let (initial, initial_byte) = publication.with_gpu_scene(|scene, _| (pages(scene), first_byte(scene))).unwrap();
    assert!((1..64).contains(&initial.len()), "expected a small overscan window, got {} pages", initial.len());
    let full_layout = engine.geometry(label).unwrap().rect.h;
    assert!(full_layout > 4_800.0);

    let delta = scroll(&mut tree, 21.0);
    engine.project(&tree, &delta, viewport(), 0.1).unwrap();
    engine.commit();
    assert_eq!(publication.with_gpu_scene(|scene, _| pages(scene)), Some(initial.clone()));

    let delta = scroll(&mut tree, 4_800.0);
    engine.project(&tree, &delta, viewport(), 0.2).unwrap();
    engine.commit();
    assert_eq!(engine.geometry(label).unwrap().rect.h, full_layout);
    publication
        .with_gpu_scene(|scene, _| {
            let after = pages(scene);
            assert!((1..64).contains(&after.len()));
            assert_ne!(after, initial);
            assert!(first_byte(scene) > initial_byte);
        })
        .unwrap();
}
