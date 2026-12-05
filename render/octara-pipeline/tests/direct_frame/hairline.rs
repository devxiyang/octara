use super::*;

#[test]
fn hairline_border_resolves_in_layout_and_covers_one_physical_pixel() {
    use octara_core::model::style::{Position, hairline};
    use octara_render::frame::assets::FrameAssets;
    use octara_render::software::{CaptureOutcome, rasterize};

    let mut tree = Tree::new(TreeId::new([17, 25], 20), Default::default());
    let mut tx = tree.transaction();
    let node = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(
        node,
        style([
            StyleProp::Position(Position::Absolute),
            StyleProp::Left(3.4.into()),
            StyleProp::Top(4.4.into()),
            StyleProp::Width(16.into()),
            StyleProp::Height(12.into()),
            StyleProp::BorderLeft(hairline()),
            StyleProp::BorderRight(hairline()),
            StyleProp::BorderTop(hairline()),
            StyleProp::BorderBottom(hairline()),
            StyleProp::border_color(Color::WHITE.into()),
        ]),
    );
    tx.place(tree.node_ref(tree.root()), 0, node);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let node = receipt.node(node).unwrap();
    delta.merge(tree.initial_delta());
    let mut engine = engine();

    for scale in [1.0, 2.0, 3.0, 1.0] {
        delta.merge(tree.apply_runtime(RuntimeOp::SetViewportScale(scale)));
        let viewport = WindowViewport { size: Size::new(40.0, 32.0), scale, ..Default::default() };
        engine.project(&tree, &delta, viewport.clone(), 0.0).unwrap();
        engine.commit(&mut tree, viewport.clone(), Duration::ZERO);
        let bounds = engine.geometry(node).unwrap();
        assert_eq!(bounds.border.top, 1.0 / scale);

        let sample = engine.sample(&tree, viewport, Duration::ZERO).unwrap();
        let frame = emit(&sample);
        let CaptureOutcome::Complete(picture) = rasterize(frame.view(), &FrameAssets::default()).unwrap() else {
            panic!("a border must be supported by software capture");
        };
        let x = (10.0 * scale) as u32;
        let top = (bounds.rect.y * scale).round() as u32;
        assert_eq!(picture.pixel(x, top - 1), Some([0; 4]));
        assert_eq!(picture.pixel(x, top), Some([255; 4]));
        assert_eq!(picture.pixel(x, top + 1), Some([0; 4]));
        delta = TreeDelta::default();
    }
}
