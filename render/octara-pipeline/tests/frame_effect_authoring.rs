#![cfg(feature = "paint")]

use octara_core::model::{
    backdrop::{BackdropBlendMode, BackdropFilter},
    custom::{CustomPass, CustomPassMode},
    geometry::{Size, WindowViewport},
    identity::TreeId,
    paint::{PaintInput, PaintProgram},
    style::{Radius, StyleProp},
    theme::{Color, Fill},
};
use octara_core::runtime::HostEngine;
use octara_core::tree::{
    NodeChange, NodeContent, NodeSpec, Tree,
    tables::{AuthoredStyle, CustomPaintBinding, PaintSlot},
};
use octara_pipeline::{DrawRole, NativeEngine, ObservedFrame};
use octara_render::frame::{BackdropStyle, PassOp};
use std::time::Duration;

fn observe(engine: &mut NativeEngine, tree: &Tree, at: f64) -> ObservedFrame {
    engine.sample_capture(tree, viewport(), Duration::from_secs_f64(at)).unwrap().observe().unwrap()
}

fn paint(program: impl Into<PaintProgram>, params: [f32; 4]) -> NodeChange {
    NodeChange::Paint(Box::new(PaintSlot {
        custom: Some(CustomPaintBinding { program: program.into(), input: PaintInput::from(params), mount: Default::default() }),
        transition: None,
    }))
}

fn style(properties: impl IntoIterator<Item = StyleProp>) -> NodeChange {
    NodeChange::Style(Box::new(AuthoredStyle { base: properties.into_iter().collect(), ..Default::default() }))
}

fn viewport() -> WindowViewport {
    WindowViewport { size: Size::new(256.0, 256.0), ..Default::default() }
}

#[test]
fn backdrop_carries_optical_parameters_and_paints_before_the_border() {
    let mut tree = Tree::new(TreeId::new([3, 21], 1), Default::default());
    let mut tx = tree.transaction();
    let node = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(
        node,
        style([
            StyleProp::Width(48.into()),
            StyleProp::Height(48.into()),
            StyleProp::background(Some(Fill::Solid(Color::BLACK.into()))),
            StyleProp::BorderTop(2.into()),
            StyleProp::border_color(Color::WHITE.into()),
            StyleProp::RadiusTopLeft(Radius::Px(2.0)),
            StyleProp::RadiusTopRight(Radius::Px(4.0)),
            StyleProp::RadiusBottomRight(Radius::Px(6.0)),
            StyleProp::RadiusBottomLeft(Radius::Px(8.0)),
        ]),
    );
    let filter = BackdropFilter {
        radius: 11.0,
        tint: Color::WHITE,
        blend_mode: BackdropBlendMode::Overlay,
        saturation: 1.5,
        contrast: 1.25,
        vibrancy: 0.125,
        grain: 0.0625,
        highlight: 0.25,
        chromatic: 0.5,
    };
    tx.change(node, paint(filter, [0.0; 4]));
    tx.place(tree.node_ref(tree.root()), 0, node);
    let (initial, mut delta) = tree.apply(tx.finish()).unwrap();
    let node = initial.node(node).unwrap();
    delta.merge(tree.initial_delta());

    let mut native = NativeEngine::new(Default::default());
    native.project(&tree, &delta, viewport(), 0.0).unwrap();
    native.commit(&mut tree, viewport(), std::time::Duration::from_secs_f64(0.0));

    let inspect = |frame: &ObservedFrame| {
        let view = frame.view();
        let ops = view.streams.pass_ops;
        let index = ops.iter().position(|op| matches!(op, PassOp::BackdropBlur { .. })).unwrap();
        let PassOp::BackdropBlur { rect, sigma_px, tint, style, clip_chain_id, .. } = ops[index] else { unreachable!() };
        assert_eq!(rect, [0.0, 0.0, 48.0, 48.0]);
        assert_eq!(sigma_px, 11.0 / 3.0);
        assert_eq!(tint, octara_render::frame::pack_half4([1.0; 4]));
        let clip = view.streams.clip_nodes[clip_chain_id as usize];
        assert_eq!(view.streams.clip_shapes[clip.shape_id as usize].radii, [2.0, 4.0, 6.0, 8.0]);
        let border = frame.draws_for(node).find(|draw| draw.role == DrawRole::Quad).unwrap();
        assert!(matches!(&ops[index + 1], PassOp::DrawSpan(span) if span.contains(&border.index)));
        style
    };
    let initial = inspect(&observe(&mut native, &tree, 0.0));
    assert_eq!(initial, BackdropStyle::from(filter));

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(node), paint(BackdropFilter { contrast: 2.0, ..filter }, [0.0; 4]));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    native.project(&tree, &delta, viewport(), 0.01).unwrap();
    native.rollback();
    assert_eq!(inspect(&observe(&mut native, &tree, 0.0)), initial);
    native.project(&tree, &delta, viewport(), 0.02).unwrap();
    native.commit(&mut tree, viewport(), Duration::from_secs_f64(0.02));
    assert_eq!(inspect(&observe(&mut native, &tree, 0.02)), BackdropStyle { contrast: 2.0, ..initial });
}

#[test]
fn authored_custom_passes_retain_per_node_uniforms() {
    let mut tree = Tree::new(TreeId::new([3, 21], 2), Default::default());
    let mut tx = tree.transaction();
    let programs = [9_u32, 11, 17].map(|key| PaintProgram::from(CustomPass::new(CustomPassMode::Retained).with_backend(key)));
    let nodes = programs.map(|program| {
        let node = tx.create(NodeSpec::new(NodeContent::Box));
        tx.change(node, style([StyleProp::Width(18.into()), StyleProp::Height(18.into())]));
        tx.change(node, paint(program, [1.0, 2.0, 3.0, 4.0]));
        node
    });
    for (index, node) in nodes.iter().copied().enumerate() {
        tx.place(tree.node_ref(tree.root()), index, node);
    }
    let (initial, mut delta) = tree.apply(tx.finish()).unwrap();
    let nodes = nodes.map(|node| initial.node(node).unwrap());
    delta.merge(tree.initial_delta());

    let mut native = NativeEngine::new(Default::default());
    native.project(&tree, &delta, viewport(), 0.0).unwrap();
    native.commit(&mut tree, viewport(), std::time::Duration::from_secs_f64(0.0));
    let read = |frame: &ObservedFrame| {
        frame
            .view()
            .streams
            .pass_ops
            .iter()
            .filter_map(|op| {
                let PassOp::CustomPass { pass_id } = *op else { return None };
                let pass = frame.assets.custom_pass(pass_id).unwrap();
                let backend = pass.program.downcast_ref::<CustomPass>().unwrap().backend::<u32>().copied();
                Some((backend, pass.input.params))
            })
            .collect::<Vec<_>>()
    };
    let initial = read(&observe(&mut native, &tree, 0.0));
    assert_eq!(initial, [9, 11, 17].map(|key| (Some(key), [1.0, 2.0, 3.0, 4.0])));

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(nodes[1]), paint(CustomPass::new(CustomPassMode::Retained).with_backend(11_u32), [5.0, 6.0, 7.0, 8.0]));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    native.project(&tree, &delta, viewport(), 0.1).unwrap();
    native.commit(&mut tree, viewport(), Duration::from_secs_f64(0.1));
    let updated = read(&observe(&mut native, &tree, 0.1));
    assert_eq!(updated, [initial[0], (Some(11), [5.0, 6.0, 7.0, 8.0]), initial[2]]);
}
