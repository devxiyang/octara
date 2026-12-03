#![cfg(feature = "paint")]

use octara_core::model::{
    geometry::{Size, WindowViewport},
    identity::TreeId,
    image::{ExternalTextureHandle, ExternalTextureKind},
    native::{NativeSlot, TypedNativeProps},
    style::StyleProp,
};
use octara_core::runtime::HostEngine;
use octara_core::tree::{NodeChange, NodeContent, NodeSpec, RuntimeOp, Tree, tables::AuthoredStyle, transaction::Retirement};
use octara_pipeline::NativeEngine;
use octara_render::{
    abi::{PrimKind, QuadPayload, SCENE_HAS_NATIVE_CUTOUT},
    pages::SceneTexture,
};

#[test]
fn native_media_frames_reuse_scene_texture_slots_without_cutouts_or_page_updates() {
    let mut tree = Tree::new(TreeId::new([3, 22], 1), Default::default());
    let mut tx = tree.transaction();
    let node = tx.create(NodeSpec::new(NodeContent::Native { kind: "video", slot: NativeSlot::Media }));
    tx.change(node, NodeChange::NativeProps(TypedNativeProps::new((), None)));
    tx.change(
        node,
        NodeChange::Style(Box::new(AuthoredStyle {
            base: [StyleProp::Width(100.into()), StyleProp::Height(80.into())].into_iter().collect(),
            ..Default::default()
        })),
    );
    tx.place(tree.node_ref(tree.root()), 0, node);
    let (receipt, mut delta) = tree.apply(tx.finish()).unwrap();
    let node = receipt.node(node).unwrap();
    delta.merge(tree.initial_delta());
    delta.merge(tree.apply_runtime(RuntimeOp::SetNativeLive { node, live: true }));

    let viewport = WindowViewport { size: Size::new(256.0, 256.0), ..Default::default() };
    let mut engine = NativeEngine::new(Default::default());
    engine.project(&tree, &delta, viewport, 0.0).unwrap();
    engine.commit(&mut tree, viewport, std::time::Duration::from_secs_f64(0.0));
    engine
        .with_gpu_scene(|projection, _| {
            assert!(!projection.primitives().any(|(source, _, _)| source == Some(node)));
            assert_eq!(projection.scene.flags & SCENE_HAS_NATIVE_CUTOUT, 0);
        })
        .unwrap();

    let inspect = |projection: &octara_pipeline::GpuProjection, frame: &ExternalTextureHandle| {
        let (source, header, payload) = projection.primitives().find(|(source, _, _)| *source == Some(node)).unwrap();
        assert_eq!(source, Some(node));
        assert_eq!(header.kind(), Some(PrimKind::RoundedQuad));
        let quad = QuadPayload::from(*payload);
        assert_eq!(quad.rect, [0.0, 15.0, 100.0, 65.0]);
        assert_eq!(projection.scene.textures, [SceneTexture::Stream(Some(frame.clone()))]);
        assert_eq!(quad.texture, 0);
        assert_eq!(projection.scene.flags & SCENE_HAS_NATIVE_CUTOUT, 0);
        let page = projection.scene.page_order().iter().copied().find(|&page| projection.page_source(page, 0) == Some(node)).unwrap();
        (page, projection.scene.page_revision(page))
    };

    let first = ExternalTextureHandle::new(ExternalTextureKind::CoreVideo, (100, 50), ());
    let previous = first.downgrade();
    let delta = tree.apply_runtime(RuntimeOp::SetNativeFrame { node, frame: Some(first.clone()) });
    engine.project(&tree, &delta, viewport, 0.01).unwrap();
    engine.commit(&mut tree, viewport, std::time::Duration::from_secs_f64(0.01));
    let initial = engine.with_gpu_scene(|projection, _| inspect(projection, &first)).unwrap();
    drop(first);

    let next = ExternalTextureHandle::new(ExternalTextureKind::CoreVideo, (100, 50), ());
    let delta = tree.apply_runtime(RuntimeOp::SetNativeFrame { node, frame: Some(next.clone()) });
    engine.project(&tree, &delta, viewport, 0.02).unwrap();
    engine.commit(&mut tree, viewport, std::time::Duration::from_secs_f64(0.02));
    assert_eq!(engine.with_gpu_scene(|projection, _| inspect(projection, &next)).unwrap(), initial);
    assert!(previous.upgrade().is_none());

    let last = next.downgrade();
    drop(next);
    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(node), Retirement::Destroy);
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport, 0.03).unwrap();
    engine.commit(&mut tree, viewport, std::time::Duration::from_secs_f64(0.03));
    engine
        .with_gpu_scene(|projection, _| {
            assert!(!projection.primitives().any(|(source, _, _)| source == Some(node)));
            assert_eq!(projection.scene.textures, [SceneTexture::Stream(None)]);
        })
        .unwrap();
    assert!(last.upgrade().is_none());
}
