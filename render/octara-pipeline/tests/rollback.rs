#![cfg(feature = "paint")]

use octara_core::model::geometry::{Size, WindowViewport};
use octara_core::model::identity::TreeId;
use octara_core::model::style::{Length, StyleProp};
use octara_core::runtime::HostEngine;
use octara_core::tree::tables::{AuthoredStyle, EditorSlot};
use octara_core::tree::{NodeChange, NodeContent, NodeSpec, Tree, TreeDelta};
use octara_pipeline::NativeEngine;
use std::sync::Arc;

#[test]
fn failed_projection_preserves_published_geometry_and_warm_caches() {
    let mut tree = Tree::new(TreeId::new([61, 32], 1), Default::default());
    let mut delta = tree.initial_delta();
    let mut tx = tree.transaction();
    let root = tree.node_ref(tree.root());
    let editor = tx.create(NodeSpec::new(NodeContent::TextInput(Box::new(EditorSlot::new("Published editor value")))));
    tx.change(
        editor,
        NodeChange::Style(Box::new(AuthoredStyle {
            base: [StyleProp::Width(Length::Px(280.0)), StyleProp::Height(Length::Px(32.0))].into_iter().collect(),
            ..Default::default()
        })),
    );
    tx.place(root, 0, editor);
    let mut untouched = None;
    for row in 1..=512 {
        let label = tx.create(NodeSpec::new(NodeContent::Text(format!("Independent document {row}").into())));
        tx.place(root, row, label);
        untouched = Some(label);
    }
    let (receipt, mounted) = tree.apply(tx.finish()).unwrap();
    delta.merge(mounted);
    let editor = receipt.node(editor).unwrap();
    let untouched = receipt.node(untouched.unwrap()).unwrap();
    let viewport =
        WindowViewport { size: Size::new(480.0, 16_000.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
    let mut engine = NativeEngine::new(Default::default());
    engine.register_font(Arc::from(&include_bytes!("../assets/fonts/Inter-Regular.ttf")[..]), &[*b"Latn"]);
    engine.project(&tree, &delta, viewport.clone(), 0.0).unwrap();
    engine.commit(&mut tree, viewport.clone(), std::time::Duration::from_secs_f64(0.0));

    let published = engine.latest().unwrap().number;
    let published_editor = engine.text_geometry(&tree, editor).unwrap();
    let published_layout = engine.geometry(editor).unwrap();
    let retained = engine.text_geometry(&tree, untouched).unwrap();
    let initial_text = engine.text_work();
    let initial_layout = engine.layout_work();
    assert_eq!(initial_text.font_generation, 1);
    assert!(initial_text.shapes_built >= 513);
    assert!(initial_layout.frames >= 515);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(editor), NodeChange::EditorValue("Candidate value with different geometry".into()));
    let (_, edit) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &edit, viewport.clone(), 0.1).unwrap();
    let candidate = engine.text_geometry(&tree, editor).unwrap();
    assert_ne!(candidate, published_editor);
    let invalid = WindowViewport { scale: 0.0, ..viewport.clone() };
    assert!(engine.project(&tree, &TreeDelta::default(), invalid, 0.1).is_err());
    let candidate_text = engine.text_work();
    let candidate_layout = engine.layout_work();
    assert_eq!(candidate_text.shapes_built - initial_text.shapes_built, 1);

    engine.rollback();
    let rolled_back = engine.text_geometry(&tree, editor).unwrap();
    assert_eq!(rolled_back, published_editor);
    assert!(Arc::ptr_eq(&rolled_back.lines, &published_editor.lines));
    assert_eq!(engine.geometry(editor), Some(published_layout));
    assert_eq!(engine.latest().unwrap().number, published);
    assert_eq!(engine.text_work(), candidate_text);
    assert_eq!(engine.layout_work(), candidate_layout);

    engine.project(&tree, &edit, viewport.clone(), 0.2).unwrap();
    engine.commit(&mut tree, viewport, std::time::Duration::from_secs_f64(0.2));
    assert_eq!(engine.latest().unwrap().number, published + 1);
    assert_eq!(engine.text_geometry(&tree, editor).unwrap(), candidate);
    assert!(Arc::ptr_eq(&engine.text_geometry(&tree, untouched).unwrap().lines, &retained.lines));
    let retried_text = engine.text_work();
    let retried_layout = engine.layout_work();
    assert_eq!(retried_text.font_generation, initial_text.font_generation);
    assert_eq!(retried_text.shapes_built, candidate_text.shapes_built);
    assert_eq!(retried_text.shape_cache_hits - candidate_text.shape_cache_hits, 1);
    assert_eq!(retried_text.documents_built - candidate_text.documents_built, 1);
    assert_eq!(retried_layout.computes, initial_layout.computes);
    assert_eq!(retried_layout.frames - candidate_layout.frames, 1);
    eprintln!(
        "rollback: {} initial frames, font generation {}, retry: {} frames, {} Taffy computes, {} new shapes, {} cache hits",
        initial_layout.frames,
        retried_text.font_generation,
        retried_layout.frames - candidate_layout.frames,
        retried_layout.computes - candidate_layout.computes,
        retried_text.shapes_built - candidate_text.shapes_built,
        retried_text.shape_cache_hits - candidate_text.shape_cache_hits,
    );
}
