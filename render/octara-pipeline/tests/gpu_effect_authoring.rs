#![cfg(feature = "paint")]

use octara_core::model::{
    backdrop::{BackdropBlendMode, BackdropFilter},
    geometry::{Size, WindowViewport},
    identity::TreeId,
    paint::{PaintInput, PaintProgram},
    style::{Radius, StyleProp},
    theme::{Color, Fill},
};
use octara_core::runtime::HostEngine;
use octara_core::tree::{
    NodeChange, NodeContent, NodeId, NodeSpec, Tree,
    tables::{AuthoredStyle, CustomPaintBinding, PaintSlot},
};
use octara_pipeline::NativeEngine;
use octara_render::{
    abi::{BackdropParameters, BackdropPayload, EXTENSION_MESH, EXTENSION_TILE, ExtensionPayload, PrimKind, pack_half4, unpack_half2},
    extensions::{MaterialBinding, MaterialId, MeshBinding, MeshPipelineId},
};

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

    let inspect = |projection: &octara_pipeline::GpuProjection| {
        let mut primitives = projection.primitives().filter(|(source, _, _)| *source == Some(node));
        let (_, header, payload) = primitives.next().unwrap();
        assert_eq!(header.kind(), Some(PrimKind::BackdropEffect));
        let effect = BackdropPayload::from(*payload);
        assert_eq!(effect.rect, [0.0, 0.0, 48.0, 48.0]);
        assert_eq!(effect.operation, BackdropBlendMode::Overlay as u32);
        assert_eq!(effect.color, u32::MAX);
        assert_eq!(unpack_half2(effect.radius)[0], 11.0);
        assert_eq!(primitives.next().unwrap().1.kind(), Some(PrimKind::RoundedQuad));
        assert!(primitives.next().is_none());
        let page = projection.scene.page_order().iter().copied().find(|&page| projection.page_source(page, 0) == Some(node)).unwrap();
        let parameters = projection.scene.backdrop_parameters[(effect.flags - 1) as usize];
        (page, projection.scene.page_revision(page), effect.flags, parameters)
    };
    let initial = native.with_gpu_scene(|projection, _| inspect(projection)).unwrap();
    assert_eq!(
        initial.3,
        BackdropParameters {
            radii: pack_half4([2.0, 4.0, 6.0, 8.0]),
            saturation: filter.saturation,
            contrast: filter.contrast,
            vibrancy: filter.vibrancy,
            grain: filter.grain,
            highlight: filter.highlight,
            chromatic: filter.chromatic,
        },
    );

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(node), paint(BackdropFilter { contrast: 2.0, ..filter }, [0.0; 4]));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    native.project(&tree, &delta, viewport(), 0.01).unwrap();
    native.rollback();
    assert_eq!(native.with_gpu_scene(|projection, _| inspect(projection)).unwrap(), initial);
    native.project(&tree, &delta, viewport(), 0.02).unwrap();
    native.commit(&mut tree, viewport(), std::time::Duration::from_secs_f64(0.02));
    let updated = native.with_gpu_scene(|projection, _| inspect(projection)).unwrap();
    assert_eq!(updated, (initial.0, initial.1, initial.2, BackdropParameters { contrast: 2.0, ..initial.3 }));
}

#[test]
fn registered_material_and_mesh_bindings_retain_per_node_uniforms() {
    let mut tree = Tree::new(TreeId::new([3, 21], 2), Default::default());
    let mut tx = tree.transaction();
    let material = MaterialBinding { id: MaterialId(9), tile: false };
    let programs: [PaintProgram; 3] =
        [material.into(), MaterialBinding { id: MaterialId(9), tile: true }.into(), MeshBinding(MeshPipelineId(17)).into()];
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
    let read = |projection: &octara_pipeline::GpuProjection, node: NodeId| {
        let (source, header, payload) = projection.primitives().find(|(source, _, _)| *source == Some(node)).unwrap();
        assert_eq!(source, Some(node));
        assert_eq!(header.kind(), Some(PrimKind::CustomMaterialOrMesh));
        let payload = ExtensionPayload::from(*payload);
        let page = projection.scene.page_order().iter().copied().find(|&page| projection.page_source(page, 0) == Some(node)).unwrap();
        let uniforms = projection.scene.extension_parameters[(payload.parameters_ptr - 1) as usize];
        (payload, page, projection.scene.page_revision(page), uniforms)
    };
    let initial = native.with_gpu_scene(|projection, _| nodes.map(|node| read(projection, node))).unwrap();
    for ((payload, _, _, params), (id, flags)) in initial.into_iter().zip([(9, 0), (9, EXTENSION_TILE), (17, EXTENSION_MESH)]) {
        assert_eq!((payload.pipeline_id, payload.flags), (id, flags));
        assert_ne!(payload.parameters_ptr, 0);
        assert_eq!(params, [1.0, 2.0, 3.0, 4.0]);
    }

    let mut tx = tree.transaction();
    tx.change(tree.node_ref(nodes[0]), paint(material, [4.0, 3.0, 2.0, 1.0]));
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    native.project(&tree, &delta, viewport(), 0.01).unwrap();
    native.commit(&mut tree, viewport(), std::time::Duration::from_secs_f64(0.01));
    let updated = native.with_gpu_scene(|projection, _| nodes.map(|node| read(projection, node))).unwrap();
    assert_eq!(updated[0], (initial[0].0, initial[0].1, initial[0].2, [4.0, 3.0, 2.0, 1.0]));
    assert_eq!(&updated[1..], &initial[1..]);
}
