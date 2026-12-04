#![cfg(feature = "layout")]

use octara_core::model::geometry::{Rect, Size, WindowViewport};
use octara_core::model::identity::{NodeId, TreeId};
use octara_core::model::style::{Length, Position, StyleProp};
use octara_core::runtime::layout::{LayoutKernel, TextMeasure};
use octara_core::tree::tables::AuthoredStyle;
use octara_core::tree::{NodeChange, NodeContent, NodeSpec, Tree};

#[test]
fn resolves_mixed_lengths_against_each_axis_with_direct_taffy_traversal() {
    let mut tree = Tree::new(TreeId::new([3, 27], 1), Default::default());
    let mut tx = tree.transaction();
    let child = tx.create(NodeSpec::new(NodeContent::Box));
    let base = [
        StyleProp::Position(Position::Absolute),
        StyleProp::Left(Length::calc(0.25, -5.0)),
        StyleProp::Top(Length::calc(0.5, -7.0)),
        StyleProp::Width(Length::calc(1.0, -24.0)),
        StyleProp::Height(Length::calc(0.25, 8.0)),
        StyleProp::PaddingTop(Length::calc(0.02, 1.0)),
    ]
    .into_iter()
    .collect();
    tx.change(child, NodeChange::Style(Box::new(AuthoredStyle { base, ..Default::default() })));
    tx.place(tree.node_ref(tree.root()), 0, child);
    let (receipt, delta) = tree.apply(tx.finish()).unwrap();
    let child = receipt.node(child).unwrap();
    let mut kernel = LayoutKernel::default();
    let mut measure = NoText;
    let mut initial = tree.initial_delta();
    initial.merge(delta);
    let viewport = WindowViewport { size: Size::new(200.0, 160.0), scale: 1.0, ..Default::default() };
    kernel.project(&tree, &initial, viewport, &mut measure);
    assert_eq!(kernel.bounds(child), Some(Rect::new(45.0, 73.0, 176.0, 48.0)));
    assert_eq!(kernel.geometry(child).unwrap().padding.top, 5.0);
    kernel.commit_stage();

    let viewport = WindowViewport { size: Size::new(400.0, 320.0), scale: 1.0, ..Default::default() };
    kernel.project(&tree, &Default::default(), viewport, &mut measure);
    assert_eq!(kernel.bounds(child), Some(Rect::new(95.0, 153.0, 376.0, 88.0)));
    assert_eq!(kernel.geometry(child).unwrap().padding.top, 9.0);
}

struct NoText;

impl TextMeasure for NoText {
    fn measure(&mut self, _: &Tree, _: NodeId, _: Option<f32>, _: Option<f32>) -> Option<Size> {
        None
    }
}
