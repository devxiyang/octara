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
fn nested_glass_keeps_one_backdrop_and_respects_transparency() {
    use octara_core::model::theme::{Material, linear_color_stop, linear_gradient};
    use octara_core::model::window::SystemPreferences;

    let mut tree = Tree::new(TreeId::new([3, 22], 1), Default::default());
    let mut tx = tree.transaction();
    let outer = tx.create(NodeSpec::new(NodeContent::Box));
    let inner = tx.create(NodeSpec::new(NodeContent::Box));
    let top_gradient = tx.create(NodeSpec::new(NodeContent::Box));
    let gradient =
        linear_gradient(90.0, linear_color_stop(Color::WHITE.with_alpha(0.25), 0.0), linear_color_stop(Color::BLACK.with_alpha(0.25), 1.0));
    let glass = |background| {
        style([
            StyleProp::Width(40.into()),
            StyleProp::Height(40.into()),
            StyleProp::Material(Material::GlassRegular),
            StyleProp::background(Some(background)),
        ])
    };
    tx.change(outer, glass(Fill::Solid(Color::WHITE.with_alpha(0.25).into())));
    tx.change(inner, glass(gradient));
    tx.change(top_gradient, glass(gradient));
    tx.place(tree.node_ref(tree.root()), 0, outer);
    tx.place(outer, 0, inner);
    tx.place(tree.node_ref(tree.root()), 1, top_gradient);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let [outer, inner, top_gradient] = [outer, inner, top_gradient].map(|node| receipt.node(node).unwrap());
    delta.merge(tree.initial_delta());

    let mut native = NativeEngine::new(Default::default());
    native.project(&tree, &delta, viewport(), 0.0).unwrap();
    native.commit(&mut tree, viewport(), Duration::ZERO);
    let observation = observe(&mut native, &tree, 0.0);
    assert_eq!(observation.view().streams.pass_ops.iter().filter(|op| matches!(op, PassOp::BackdropBlur { .. })).count(), 2);

    let delta = tree.set_system_preferences(&SystemPreferences { reduced_transparency: true, ..Default::default() });
    native.project(&tree, &delta, viewport(), 0.1).unwrap();
    native.commit(&mut tree, viewport(), Duration::from_millis(100));
    let observation = observe(&mut native, &tree, 0.1);
    assert!(observation.view().streams.pass_ops.iter().all(|op| matches!(op, PassOp::DrawSpan(_))));

    for node in [outer, inner, top_gradient] {
        let fallback = tree.material_style(node, Material::GlassRegular).fallback;
        let draw = observation.draws_for(node).next().unwrap();
        assert_eq!(draw.role, DrawRole::Quad);
        assert_eq!(octara_render::frame::unpack_half4(draw.item.color)[3], fallback.components[3]);
    }

    let mut delta = tree.set_system_preferences(&SystemPreferences { glass_opacity: 1.0, ..Default::default() });
    let mut tx = tree.transaction();
    let clear = tree.theme().clone().override_with(|theme| theme.set_glass_opacity(0.0));
    tx.change(tree.node_ref(inner), NodeChange::Theme(Some(Box::new(clear))));
    let (_, scoped) = tree.apply(tx.finish()).unwrap();
    delta.merge(scoped);
    native.project(&tree, &delta, viewport(), 0.2).unwrap();
    native.commit(&mut tree, viewport(), Duration::from_millis(200));
    let observation = observe(&mut native, &tree, 0.2);
    assert!(observation.draws_for(outer).any(|draw| draw.role == DrawRole::Quad));
    assert_eq!(observation.view().streams.pass_ops.iter().filter(|op| matches!(op, PassOp::BackdropBlur { .. })).count(), 1);
}

#[test]
fn scroll_edge_feather_is_a_clip_with_no_backdrop_pass() {
    use octara_core::model::{geometry::Edge, scroll::ScrollEdge, style::Overflow};
    use octara_render::frame::CLIP_FEATHER_BOTTOM;

    let mut tree = Tree::new(TreeId::new([3, 23], 1), Default::default());
    let mut tx = tree.transaction();
    let port = tx.create(NodeSpec::new(NodeContent::Box));
    let contents = tx.create(NodeSpec::new(NodeContent::Box));
    tx.change(
        port,
        style([
            StyleProp::Width(64.into()),
            StyleProp::Height(32.into()),
            StyleProp::OverflowY(Overflow::Scroll),
            StyleProp::ScrollEdge(Edge::Bottom, ScrollEdge::Soft),
        ]),
    );
    tx.change(
        contents,
        style([
            StyleProp::Width(64.into()),
            StyleProp::Height(100.into()),
            StyleProp::Shrink(0.0),
            StyleProp::background(Some(Fill::Solid(Color::BLACK.into()))),
        ]),
    );
    tx.place(tree.node_ref(tree.root()), 0, port);
    tx.place(port, 0, contents);
    let (_, mut delta) = tree.apply(tx.finish()).unwrap();
    delta.merge(tree.initial_delta());
    let mut native = NativeEngine::new(Default::default());
    native.project(&tree, &delta, viewport(), 0.0).unwrap();
    native.commit(&mut tree, viewport(), Duration::ZERO);
    let observation = observe(&mut native, &tree, 0.0);
    let view = observation.view();
    assert!(view.streams.clip_nodes.iter().any(|clip| clip.flags & CLIP_FEATHER_BOTTOM != 0));
    assert!(matches!(view.streams.pass_ops, [PassOp::DrawSpan(range)] if !range.is_empty()));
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

#[test]
fn builtin_backdrop_uses_scoped_opacity_and_reduce_transparency() {
    use octara_core::model::{custom::BackdropEffect, theme::Theme, window::SystemPreferences};

    let mut tree = Tree::new(TreeId::new([3, 24], 1), Default::default());
    let mut tx = tree.transaction();
    let node = tx.create(NodeSpec::new(NodeContent::Box));
    let filter =
        BackdropFilter { tint: Color::WHITE.with_alpha(0.2), highlight: 0.12, chromatic: 0.16, ..BackdropFilter::liquid_glass(16.0) };
    let fill = Color::new([0.25, 0.5, 0.0, 0.3]);
    tx.change(
        node,
        style([StyleProp::Width(40.into()), StyleProp::Height(40.into()), StyleProp::background(Some(Fill::Solid(fill.into())))]),
    );
    tx.change(node, paint(BackdropEffect::Builtin(filter), [0.0; 4]));
    tx.change(node, NodeChange::Theme(Some(Box::new(Theme::default().override_with(|theme| theme.set_glass_opacity(0.75))))));
    tx.place(tree.node_ref(tree.root()), 0, node);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let node = receipt.node(node).unwrap();
    delta.merge(tree.initial_delta());
    let mut engine = NativeEngine::new(Default::default());
    engine.project(&tree, &delta, viewport(), 0.0).unwrap();
    engine.commit(&mut tree, viewport(), Duration::ZERO);
    let observation = observe(&mut engine, &tree, 0.0);
    let backdrop = tree.backdrop_style(node).unwrap().backdrop.unwrap();
    assert_eq!(backdrop.highlight, 0.03);
    assert_eq!(backdrop.chromatic, 0.04);
    assert!((backdrop.tint.components[3] - 0.8).abs() < f32::EPSILON);
    assert!(observation.view().streams.pass_ops.iter().any(|op| matches!(op, PassOp::BackdropBlur { .. })));

    let mut tx = tree.transaction();
    tx.change(
        tree.node_ref(node),
        NodeChange::Theme(Some(Box::new(Theme::default().override_with(|theme| theme.set_glass_opacity(0.999))))),
    );
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.1).unwrap();
    engine.commit(&mut tree, viewport(), Duration::from_millis(100));
    assert!(observe(&mut engine, &tree, 0.1).view().streams.pass_ops.iter().all(|op| matches!(op, PassOp::DrawSpan(_))));

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(node), NodeChange::Theme(None));
    let (_, mut delta) = tree.apply(tx.finish()).unwrap();
    delta.merge(tree.set_system_preferences(&SystemPreferences { reduced_transparency: true, ..Default::default() }));
    engine.project(&tree, &delta, viewport(), 0.2).unwrap();
    engine.commit(&mut tree, viewport(), Duration::from_millis(200));
    let reduced = observe(&mut engine, &tree, 0.2);
    assert!(reduced.view().streams.pass_ops.iter().all(|op| matches!(op, PassOp::DrawSpan(_))));
    assert_eq!(reduced.draws_for(node).next().unwrap().item.color, octara_render::frame::abi::pack_color(fill.with_alpha(1.0)));
}

#[test]
fn concentric_radius_follows_the_capsules_laid_out_height() {
    let mut tree = Tree::new(TreeId::new([3, 25], 1), Default::default());
    let mut tx = tree.transaction();
    let capsule = tx.create(NodeSpec::new(NodeContent::Box));
    let inset = tx.create(NodeSpec::new(NodeContent::Box));
    let capsule_style = |height| {
        style([
            StyleProp::Width(90.into()),
            StyleProp::Height(height),
            StyleProp::PaddingTop(4.into()),
            StyleProp::PaddingRight(4.into()),
            StyleProp::PaddingBottom(4.into()),
            StyleProp::PaddingLeft(4.into()),
            StyleProp::RadiusTopLeft(Radius::Full),
            StyleProp::RadiusTopRight(Radius::Full),
            StyleProp::RadiusBottomRight(Radius::Full),
            StyleProp::RadiusBottomLeft(Radius::Full),
        ])
    };
    tx.change(capsule, capsule_style(44.into()));
    tx.change(
        inset,
        style([
            StyleProp::Width(64.into()),
            StyleProp::Height(36.into()),
            StyleProp::background(Some(Fill::Solid(Color::WHITE.into()))),
            StyleProp::RadiusTopLeft(Radius::Concentric),
            StyleProp::RadiusTopRight(Radius::Concentric),
            StyleProp::RadiusBottomRight(Radius::Concentric),
            StyleProp::RadiusBottomLeft(Radius::Concentric),
        ]),
    );
    tx.place(tree.node_ref(tree.root()), 0, capsule);
    tx.place(capsule, 0, inset);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let [capsule, inset] = [capsule, inset].map(|node| receipt.node(node).unwrap());
    delta.merge(tree.initial_delta());
    let mut engine = NativeEngine::new(Default::default());
    engine.project(&tree, &delta, viewport(), 0.0).unwrap();
    engine.commit(&mut tree, viewport(), Duration::ZERO);
    assert_eq!(tree.layout_corner_radii(inset, |node| engine.geometry(node)), [18.0; 4]);

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(capsule), capsule_style(36.into()));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport(), 0.1).unwrap();
    engine.commit(&mut tree, viewport(), Duration::from_millis(100));
    assert_eq!(tree.layout_corner_radii(inset, |node| engine.geometry(node)), [14.0; 4]);
}
