#![cfg(feature = "paint")]

use octara_model::geometry::{Point, Rect, Size, WindowViewport};
use octara_model::identity::{NativeId, NodeId, TreeId};
use octara_model::native::NativeSlot;
use octara_model::paint::{FrameScene, Image, ImagePaint, Item, Part, Quad};
use octara_model::theme::{Color, rgb};
use octara_pipeline::{GpuProjection, NativeEngine};
use octara_render::abi::{CutoutPayload, PRIMS_PER_PAGE, PrimKind, QuadPayload, SCENE_HAS_NATIVE_CUTOUT, WORLD_VISIBLE, WorldSpatial};
use octara_render::pages::SceneTexture;
use octara_runtime::HostEngine;
use octara_tree::{Tree, TreeDelta};
use std::sync::Arc;

fn quad(node: NodeId, rect: Rect) -> Item {
    Item::Quad(Quad {
        source: node,
        rect,
        radius: [0.0; 4],
        fill: Some(rgb(0xff0000)),
        gradient: None,
        border: [0.0; 4],
        border_color: Color::TRANSPARENT,
    })
}

#[test]
fn logical_primitives_keep_painter_order_across_page_boundaries() {
    let count = 143u32;
    let parts = (0..count).map(|index| Part::item(quad(NodeId::new(index, 1).unwrap(), Rect::new(index as f32, 0.0, 1.0, 1.0)))).collect();
    let frame = FrameScene::new(Size::new(count as f32, 1.0), Color::TRANSPARENT, parts);
    let projection = GpuProjection::from_draw(&frame).unwrap();
    let scene = &projection.scene;
    assert_eq!(scene.spatial_nodes.len(), 1);
    assert_eq!(scene.page_order().len(), (count as usize).div_ceil(PRIMS_PER_PAGE));

    let mut index = 0;
    for &page in scene.page_order() {
        let desc = scene.page_descs()[page.index() as usize];
        let segment = scene.segment(desc.segment_index()).unwrap();
        let base = desc.page_in_segment as usize * PRIMS_PER_PAGE;
        for lane in 0..desc.primitive_count() {
            let header = segment.headers()[base + lane];
            assert_eq!(header.kind(), Some(PrimKind::SolidOpaque));
            assert_eq!(header.payload_slot, lane as u32);
            assert_eq!(header.z_or_hit_id, index);
            assert_eq!(projection.page_source(page, lane), NodeId::new(index, 1));
            index += 1;
        }
    }
    assert_eq!(index, count);
}

#[test]
fn adjacent_images_share_spatial_pages_and_hold_the_sampled_version() {
    let source = NodeId::new(1, 1).unwrap();
    let image = Image::rgba(1, 1, vec![3, 2, 1, 255]);
    let sample = image.sample();
    let parts = (0..100)
        .map(|index| {
            let rect = Rect::new(index as f32, 0.0, 1.0, 1.0);
            Part::item(Item::Image(ImagePaint { source, image: sample.clone(), rect, bounds: rect, radius: [0.0; 4], opacity: 1.0 }))
        })
        .collect();
    let frame = FrameScene::new(Size::new(100.0, 1.0), Color::TRANSPARENT, parts);
    image.set(1, 1, vec![7, 8, 9, 255]);
    let projection = GpuProjection::from_draw(&frame).unwrap();
    let scene = &projection.scene;
    assert_eq!(scene.spatial_nodes.len(), 1);
    assert_eq!(scene.page_order().len(), 2);
    let [SceneTexture::Pixels(pixels)] = scene.textures.as_slice() else { panic!("one immutable texture sample expected") };
    assert_eq!(pixels.frame().rgba.as_ref(), [3, 2, 1, 255]);
    let segment = scene.segment(0).unwrap();
    assert_eq!(QuadPayload::from(segment.payloads()[0]).texture, 0);
}

#[test]
fn cutout_hit_routing_uses_completed_spatial_bounds_and_painter_order() {
    let native = NodeId::new(1, 1).unwrap();
    let overlay = NodeId::new(2, 1).unwrap();
    let frame = FrameScene::new(
        Size::new(100.0, 100.0),
        rgb(0xffffff),
        vec![
            Part::item(Item::Native {
                source: native,
                rect: Rect::new(10.0, 10.0, 60.0, 60.0),
                radius: [12.0; 4],
                slot: NativeSlot::Underlay,
                cut: true,
            }),
            Part::item(quad(overlay, Rect::new(45.0, 30.0, 30.0, 30.0))),
        ],
    );
    let projection = GpuProjection::from_draw(&frame).unwrap();
    let scene = &projection.scene;
    assert_eq!(scene.flags & SCENE_HAS_NATIVE_CUTOUT, SCENE_HAS_NATIVE_CUTOUT);
    let segment = scene.segment(0).unwrap();
    assert_eq!(segment.headers()[1].kind(), Some(PrimKind::NativeCutout));
    assert_eq!(CutoutPayload::from(segment.payloads()[1]).radii, [12.0; 4]);
    let mut cutouts = projection.native_cutout_geometry();
    let geometry = cutouts.next().unwrap();
    assert_eq!(geometry.id, NativeId::from(native));
    assert_eq!(geometry.rect, Rect::new(10.0, 10.0, 60.0, 60.0));
    assert_eq!(geometry.clip, Rect::new(0.0, 0.0, 100.0, 100.0));
    assert!(cutouts.next().is_none());

    let mut spatial = WorldSpatial {
        world_scale: [1.0, 1.0],
        world_clip: [0.0, 0.0, 100.0, 100.0],
        world_opacity: 1.0,
        flags: WORLD_VISIBLE,
        ..WorldSpatial::default()
    };
    assert_eq!(projection.native_cutout_at(&[spatial], Point::new(26.0, 26.0)), Some(NativeId::from(native)));
    assert_eq!(projection.native_cutout_at(&[spatial], Point::new(10.0, 10.0)), None);
    assert_eq!(projection.native_cutout_at(&[spatial], Point::new(50.0, 50.0)), None);
    spatial.world_origin = [20.0, 0.0];
    spatial.world_clip[0] = 35.0;
    assert_eq!(projection.native_cutout_at(&[spatial], Point::new(26.0, 26.0)), None);
    assert_eq!(projection.native_cutout_at(&[spatial], Point::new(46.0, 26.0)), Some(NativeId::from(native)));
}

#[test]
fn a_dpi_only_change_keeps_the_committed_logical_pages() {
    let tree = Tree::new(TreeId::new([6, 17], 1), Default::default());
    let mut engine = NativeEngine::new(Default::default());
    let publication = engine.publication();
    let viewport = WindowViewport { size: Size::new(320.0, 200.0), ..WindowViewport::default() };
    engine.project(&tree, &TreeDelta::default(), viewport, 0.0).unwrap();
    engine.commit();
    let original = publication.latest().unwrap().gpu_projection().unwrap();
    engine.project(&tree, &TreeDelta::default(), WindowViewport { scale: 2.0, ..viewport }, 1.0).unwrap();
    engine.commit();
    let after_move = publication.latest().unwrap().gpu_projection().unwrap();
    assert!(Arc::ptr_eq(&original, &after_move));
}
