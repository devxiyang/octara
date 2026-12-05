#![cfg(feature = "layout")]

use octara_core::model::geometry::{Size, WindowViewport};
use octara_core::model::style::{AlignItems, StyleProp};
use octara_core::runtime::layout::{LayoutKernel, TextMeasure};
use octara_core::tree::tables::AuthoredStyle;
use octara_core::tree::{NodeChange, NodeContent, NodeId, NodeSpec, Tree, TreeDelta, TreeId};

struct CellMeasure {
    columns: f32,
    revision: u64,
}

impl TextMeasure for CellMeasure {
    fn measure(&mut self, tree: &Tree, node: NodeId, _: Option<f32>, _: Option<f32>) -> Option<Size> {
        tree.text(node).map(|_| Size::new(self.columns, 1.0))
    }

    fn revision(&self) -> u64 {
        self.revision
    }
}

#[test]
fn host_text_measurements_drive_layout_and_invalidate_the_cache() {
    let mut tree = Tree::new(TreeId::new([3, 5], 1), Default::default());
    let mut tx = tree.transaction();
    let label = tx.create(NodeSpec::new(NodeContent::Text("label".into())));
    tx.change(
        label,
        NodeChange::Style(Box::new(AuthoredStyle {
            base: [StyleProp::AlignSelf(Some(AlignItems::Start))].into_iter().collect(),
            ..Default::default()
        })),
    );
    tx.place(tree.node_ref(tree.root()), 0, label);
    let (receipt, created) = tree.apply(tx.finish()).unwrap();
    let label = receipt.node(label).unwrap();
    let mut delta = tree.initial_delta();
    delta.merge(created);

    let viewport = WindowViewport { size: Size::new(40.0, 20.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0, ..Default::default() };
    let mut layout = LayoutKernel::default();
    let mut cells = CellMeasure { columns: 5.0, revision: 0 };
    layout.project(&tree, &delta, viewport.clone(), &mut cells);
    layout.commit_stage();
    assert_eq!(layout.bounds(label).unwrap().w, 5.0);

    cells.columns = 9.0;
    cells.revision += 1;
    layout.project(&tree, &TreeDelta::default(), viewport, &mut cells);
    assert_eq!(layout.bounds(label).unwrap().w, 9.0);
    layout.rollback_stage();
    assert_eq!(layout.bounds(label).unwrap().w, 5.0);
}

#[test]
fn a_host_can_reuse_verified_leaf_frames_and_fall_back_after_size_changes() {
    struct StableText(bool);
    impl TextMeasure for StableText {
        fn measure(&mut self, _: &Tree, _: NodeId, _: Option<f32>, _: Option<f32>) -> Option<Size> {
            Some(Size::new(if self.0 { 4.0 } else { 8.0 }, 1.0))
        }

        fn measurements_unchanged(&mut self, _: &Tree, _: NodeId) -> bool {
            self.0
        }
    }

    let mut tree = Tree::new(TreeId::new([3, 5], 1), Default::default());
    let mut txn = tree.transaction();
    let label = txn.create(NodeSpec::new(NodeContent::Text("one".into())));
    txn.change(
        label,
        NodeChange::Style(Box::new(AuthoredStyle {
            base: [StyleProp::AlignSelf(Some(AlignItems::Start))].into_iter().collect(),
            ..Default::default()
        })),
    );
    txn.place(tree.node_ref(tree.root()), 0, label);
    let (receipt, created) = tree.apply(txn.finish()).unwrap();
    let label = receipt.node(label).unwrap();
    let mut delta = tree.initial_delta();
    delta.merge(created);
    let viewport = WindowViewport { size: Size::new(40.0, 20.0), ..Default::default() };
    let mut kernel = LayoutKernel::default();
    let mut measure = StableText(true);
    kernel.project(&tree, &delta, viewport.clone(), &mut measure);
    kernel.commit_stage();
    let before = kernel.bounds(label);
    let computes = kernel.work().computes;
    for (text, stable) in [("two", true), ("a longer label", false)] {
        let mut txn = tree.transaction();
        txn.change(tree.node_ref(label), NodeChange::Text(text.into()));
        let (_, delta) = tree.apply(txn.finish()).unwrap();
        measure.0 = stable;
        assert_eq!(kernel.reuse_text_frames(&tree, &delta, viewport.clone(), &mut measure), stable);
        if stable {
            assert_eq!(kernel.work().computes, computes);
            assert_eq!(kernel.bounds(label), before);
        } else {
            kernel.project(&tree, &delta, viewport.clone(), &mut measure);
            assert_eq!(kernel.bounds(label).unwrap().w, 8.0);
        }
        kernel.commit_stage();
    }
}
