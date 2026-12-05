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
use octara_pipeline::{NativeEngine, ObservedFrame};
use octara_render::frame::{DrawPayload, assets::ImageBindingSource};
use std::time::Duration;

fn observe(engine: &mut NativeEngine, tree: &Tree, viewport: WindowViewport, time: f64) -> ObservedFrame {
    engine.sample_capture(tree, viewport, Duration::from_secs_f64(time)).unwrap().observe().unwrap()
}

#[test]
fn native_media_frames_keep_geometry_and_hold_pixels_until_the_last_reader() {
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
    engine.project(&tree, &delta, viewport.clone(), 0.0).unwrap();
    engine.commit(&mut tree, viewport.clone(), std::time::Duration::from_secs_f64(0.0));
    assert!(observe(&mut engine, &tree, viewport.clone(), 0.0).draws_for(node).next().is_none());
    assert!(!engine.latest().unwrap().has_native_cutout);
    let inspect = |observed: &ObservedFrame, frame: &ExternalTextureHandle| {
        let draw = observed.draws_for(node).next().unwrap();
        assert_eq!(draw.item.bounds, [0.0, 15.0, 100.0, 65.0]);
        let Some(DrawPayload::Image(image)) = draw.item.decoded_payload() else { panic!("native media image draw") };
        assert_eq!(observed.assets.image(image.texture_slot), Some(&ImageBindingSource::External(frame.clone())));
        assert_eq!(observed.draws_for(node).count(), 1);
        draw.item
    };

    let first = ExternalTextureHandle::new(ExternalTextureKind::CoreVideo, (100, 50), ());
    let previous = first.downgrade();
    let delta = tree.apply_runtime(RuntimeOp::SetNativeFrame { node, frame: Some(first.clone()) });
    engine.project(&tree, &delta, viewport.clone(), 0.01).unwrap();
    engine.commit(&mut tree, viewport.clone(), std::time::Duration::from_secs_f64(0.01));
    let initial = observe(&mut engine, &tree, viewport.clone(), 0.01);
    let first_draw = inspect(&initial, &first);
    drop(first);

    let next = ExternalTextureHandle::new(ExternalTextureKind::CoreVideo, (100, 50), ());
    let delta = tree.apply_runtime(RuntimeOp::SetNativeFrame { node, frame: Some(next.clone()) });
    engine.project(&tree, &delta, viewport.clone(), 0.02).unwrap();
    engine.commit(&mut tree, viewport.clone(), std::time::Duration::from_secs_f64(0.02));
    let current = observe(&mut engine, &tree, viewport.clone(), 0.02);
    assert_eq!(inspect(&current, &next), first_draw);
    assert!(previous.upgrade().is_some(), "the earlier frame still reads its own pixels");
    drop(initial);
    assert!(previous.upgrade().is_none());
    drop(current);

    let last = next.downgrade();
    drop(next);
    let mut tx = tree.transaction();
    tx.retire(tree.node_ref(node), Retirement::Destroy);
    let (_, delta) = tree.apply(tx.finish()).unwrap();
    engine.project(&tree, &delta, viewport.clone(), 0.03).unwrap();
    engine.commit(&mut tree, viewport.clone(), std::time::Duration::from_secs_f64(0.03));
    let retired = observe(&mut engine, &tree, viewport, 0.03);
    assert!(retired.draws_for(node).next().is_none());
    assert_eq!(retired.assets.images().len(), 0);
    assert!(last.upgrade().is_none());
}
