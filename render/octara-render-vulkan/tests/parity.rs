#![cfg(any(target_os = "linux", target_os = "windows", target_os = "android"))]

use octara_model::image::Image;
use octara_render::{GpuScene, abi::*, pages::SceneTexture};
use octara_render_vulkan::{FrameParameters, GpuContext, Readback, VulkanError, capture, capture_frame};
use std::sync::Arc;

fn device() -> Option<Arc<GpuContext>> {
    match GpuContext::headless() {
        Ok(device) => Some(device),
        Err(VulkanError::Unsupported(reason)) if std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => {
            eprintln!("{}: {}", reason.code, reason.message);
            None
        }
        Err(error) => panic!("{error}"),
    }
}

fn push(scene: &mut GpuScene, primitives: &[(PrimHeader, PrimPayload)], bounds: [f32; 4]) {
    for page in primitives.chunks(PRIMS_PER_PAGE) {
        scene.alloc_page(NO_SPATIAL_NODE, 0, bounds, page).unwrap();
    }
}

fn pixel(readback: &Readback, x: usize, y: usize) -> [u8; 4] {
    let i = (readback.width as usize * y + x) * 4;
    readback.rgba[i..i + 4].try_into().unwrap()
}

fn channels(actual: [u8; 4], expected: [u8; 4], error: u8) {
    for (actual_component, expected_component) in actual.into_iter().zip(expected) {
        assert!(actual_component.abs_diff(expected_component) <= error, "{actual:?} differs from {expected:?}");
    }
}

fn primitive(kind: PrimKind, p: impl Into<PrimPayload>) -> (PrimHeader, PrimPayload) {
    (PrimHeader::new(kind, 0, NO_SPATIAL_NODE, 0), p.into())
}

fn fill(rect: [f32; 4], rgba: [u8; 4]) -> (PrimHeader, PrimPayload) {
    primitive(PrimKind::SolidOpaque, SolidPayload { rect, color: u32::from_le_bytes(rgba), ..Default::default() })
}

fn quad(rect: [f32; 4], rgba: [u8; 4]) -> (PrimHeader, PrimPayload) {
    primitive(PrimKind::RoundedQuad, QuadPayload { rect, color: u32::from_le_bytes(rgba), ..Default::default() })
}

#[test]
fn gpu_depth_and_alpha_preserve_cutouts_and_order() {
    let Some(context) = device() else { return };
    assert!(Arc::ptr_eq(&context, &GpuContext::headless().unwrap()));
    let mut scene = GpuScene::new();
    let all = [0., 0., 24., 12.];
    push(
        &mut scene,
        &[
            fill(all, [255, 0, 0, 255]),
            quad([4., 2., 17., 7.], [0, 0, 255, 128]),
            primitive(PrimKind::NativeCutout, CutoutPayload { rect: [8., 0., 17., 12.], radii: [2.; 4] }),
            quad([11., 2., 22., 7.], [0, 255, 0, 128]),
            fill([18., 2., 24., 8.], [255, 255, 0, 255]),
        ],
        all,
    );
    let actual = capture(context, &scene, 24, 12, 1.0).unwrap();
    channels(pixel(&actual, 2, 3), [255, 0, 0, 255], 0);
    channels(pixel(&actual, 5, 3), [187, 0, 188, 255], 2);
    channels(pixel(&actual, 9, 3), [0, 0, 0, 0], 0);
    channels(pixel(&actual, 12, 3), [0, 255, 0, 128], 2);
    channels(pixel(&actual, 20, 3), [255, 255, 0, 255], 0);
    assert_eq!(actual.feedback.visible_opaque_count, 3);
    assert_eq!(actual.feedback.visible_alpha_count, 2);
    assert_eq!(actual.feedback.indirect_draw_count, 3);
}

#[test]
fn one_indirect_command_samples_one_hundred_distinct_image_slots() {
    let Some(context) = device() else { return };
    let mut scene = GpuScene::new();
    let mut primitives = Vec::new();
    let colors = (0..100_u8).map(|i| [i * 2, 255 - i * 2, 37, 255]).collect::<Vec<_>>();
    for (i, rgba) in colors.iter().copied().enumerate() {
        let x = i as f32 * 2.0;
        scene.textures.push(SceneTexture::Pixels(Image::rgba(1, 1, rgba).sample()));
        primitives.push(primitive(
            PrimKind::SolidOpaque,
            SolidPayload { rect: [x, 0.0, x + 2.0, 4.0], color: u32::MAX, texture: i as u32, ..Default::default() },
        ));
    }
    push(&mut scene, &primitives, [0., 0., 200., 4.]);
    let readback = capture(context, &scene, 200, 4, 1.0).unwrap();
    for (i, rgba) in colors.into_iter().enumerate() {
        channels(pixel(&readback, i * 2 + 1, 2), rgba, 1);
    }
    assert_eq!(readback.feedback.indirect_draw_count, 1);
    assert_eq!(readback.feedback.scene_primitive_count, 100);
}

#[test]
fn gpu_world_sampling_retires_tracks_and_pick_uses_transformed_geometry() {
    let Some(context) = device() else { return };
    let mut scene = GpuScene::new();
    scene.flags = SCENE_PICKING;
    scene.tracks.push(MotionTrack {
        kind: MOTION_MOMENTUM,
        duration_s: 1.0,
        stiffness: 2.0,
        from: [0.; 4],
        to: [16., 0., 0., 0.],
        ..Default::default()
    });
    scene.spatial_nodes.extend([
        SpatialNode {
            parent: NO_SPATIAL_NODE,
            flags: SPATIAL_SCROLL | SPATIAL_HAS_CLIP,
            track_offset_id: 0,
            track_opacity_id: NO_TRACK,
            local_clip: [0., 0., 48., 16.],
            base_opacity: 1.0,
            ..Default::default()
        },
        SpatialNode {
            parent: 0,
            depth: 1,
            track_offset_id: NO_TRACK,
            track_opacity_id: NO_TRACK,
            local_origin: [32.0, 4.0],
            base_opacity: 1.0,
            ..Default::default()
        },
    ]);
    let mut red = fill([0., 0., 8., 8.], [255, 0, 0, 255]);
    red.0.spatial_id = 1;
    red.0.z_or_hit_id = 15;
    scene.alloc_page(1, 0, [0., 0., 8., 8.], &[red]).unwrap();

    let early = capture_frame(context.clone(), &scene, 48, 16, FrameParameters { pointer_px: [34., 6.], ..Default::default() }).unwrap();
    assert_eq!(early.feedback.any_track_active, 1);
    assert_eq!(early.feedback.picked_node_packed, 15);
    assert_eq!(early.world_spatial[1].world_origin, [32.0, 4.0]);
    assert_eq!(pixel(&early, 34, 6), [255, 0, 0, 255]);

    let late =
        capture_frame(context, &scene, 48, 16, FrameParameters { frame_time_s: 2.0, pointer_px: [18., 6.], ..Default::default() }).unwrap();
    assert_eq!(late.feedback.any_track_active, 0);
    assert_eq!(late.feedback.picked_node_packed, 15);
    assert_eq!(late.world_spatial[0].world_origin, [0.0, 0.0]);
    assert_eq!(late.world_spatial[1].world_origin, [16.0, 4.0]);
    assert_eq!(pixel(&late, 18, 6), [255, 0, 0, 255]);
    assert_eq!(pixel(&late, 32, 6), [0, 0, 0, 0]);
}

#[test]
fn gpu_scan_preserves_order_across_twenty_thousand_overlapping_primitives() {
    let Some(context) = device() else { return };
    let mut scene = GpuScene::new();
    scene.flags = SCENE_PICKING;
    let bounds = [0., 0., 4., 4.];
    let mut primitives = Vec::with_capacity(20_000);
    for i in 0..19_998 {
        let mut red = if i % 2 == 0 { fill(bounds, [255, 0, 0, 255]) } else { quad(bounds, [0, 0, 255, 128]) };
        red.0.z_or_hit_id = i + 1;
        primitives.push(red);
    }
    primitives.push(fill(bounds, [0, 255, 0, 255]));
    let mut front = quad(bounds, [255, 0, 0, 128]);
    front.0.z_or_hit_id = 20_000;
    primitives.push(front);
    push(&mut scene, &primitives, bounds);
    let actual = capture_frame(context, &scene, 4, 4, FrameParameters { pointer_px: [2.0, 2.0], ..Default::default() }).unwrap();
    channels(pixel(&actual, 2, 2), [188, 187, 0, 255], 2);
    assert_eq!(actual.feedback.scene_primitive_count, 20_000);
    assert_eq!(actual.feedback.visible_opaque_count, 10_000);
    assert_eq!(actual.feedback.visible_alpha_count, 10_000);
    assert_eq!(actual.feedback.picked_node_packed & 0xfffff, 20_000);
}

#[test]
fn gpu_prefix_lists_compute_all_row_offsets_and_extent() {
    let Some(context) = device() else { return };
    let mut scene = GpuScene::new();
    let heights = (0..100_000).map(|i| (i % 7 + 1) as f32 * 0.5).collect::<Vec<_>>();
    let mut expected = vec![4.0_f32];
    for &height in &heights {
        expected.push(expected.last().unwrap() + height);
    }
    scene.prefix_lists.extend([
        octara_render::pages::PrefixList { extents: heights, origin: 4.0 },
        octara_render::pages::PrefixList { extents: vec![], origin: -7.0 },
    ]);
    let readback = capture(context, &scene, 1, 1, 1.0).unwrap();
    assert_eq!(readback.prefix_offsets, [expected, vec![-7.0]]);
}

#[test]
fn gpu_anchors_flip_and_procedural_scrollbars_follow_sampled_offsets() {
    let Some(context) = device() else { return };
    let mut scene = GpuScene::new();
    let fixed = SpatialNode {
        parent: NO_SPATIAL_NODE,
        track_offset_id: NO_TRACK,
        track_opacity_id: NO_TRACK,
        base_opacity: 1.0,
        ..Default::default()
    };
    scene.spatial_nodes.extend([
        SpatialNode { local_origin: [15., 1.], local_clip: [0., 0., 8., 4.], ..fixed },
        fixed,
        SpatialNode {
            flags: SPATIAL_HAS_CLIP | SPATIAL_SCROLL,
            local_origin: [25., 0.],
            local_clip: [0., 0., 15., 20.],
            local_scroll: [0., 40.],
            ..fixed
        },
    ]);
    let mut green = fill([0., 0., 10., 6.], [0, 255, 0, 255]);
    green.0.spatial_id = 1;
    scene.alloc_page(1, 0, [0., 0., 10., 6.], &[green]).unwrap();
    scene.anchors.push(AnchorConstraint {
        target_spatial_id: 1,
        anchor_spatial_id: 0,
        preferred_side: ANCHOR_TOP,
        flags: ANCHOR_AUTO_FLIP | ANCHOR_CLAMP_VIEWPORT,
        floating_size: [10., 6.],
        margin_px: 1.0,
        arrow_page_prim_ref: u32::MAX,
    });
    let mut thumb = quad([0., 0., 3., 3.], [255, 0, 0, 255]);
    thumb.0.spatial_id = 2;
    let page = scene.alloc_page(2, 0, [0., 0., 3., 3.], &[thumb]).unwrap();
    scene.scrollbars.push(ScrollbarDesc {
        scroll_spatial_id: 2,
        target_page_prim_ref: page.index() * 64,
        axis: SCROLLBAR_VERTICAL,
        min_thumb_px: 2.0,
        content_extent: 80.0,
        viewport_extent: 20.0,
        last_active_time_s: 0.1,
        track_insets: [1.; 4],
    });
    let readback = capture_frame(context, &scene, 40, 25, FrameParameters { frame_time_s: 0.2, ..Default::default() }).unwrap();
    assert_eq!(readback.world_spatial[1].world_origin, [14.0, 6.0]);
    assert_eq!(readback.world_spatial[1].flags & WORLD_ANCHOR_FLIPPED, WORLD_ANCHOR_FLIPPED);
    assert_eq!(readback.feedback.any_track_active, 1);
    assert_eq!(pixel(&readback, 17, 7), [0, 255, 0, 255]);
    assert_eq!(pixel(&readback, 38, 12), [255, 0, 0, 255]);
    assert_eq!(pixel(&readback, 38, 2), [0, 0, 0, 0]);
}

#[test]
fn gpu_word_wrap_updates_two_hundred_paragraph_heights() {
    let Some(context) = device() else { return };
    let mut scene = GpuScene::new();
    let font = &include_bytes!("../../../ui/octara-fonts/fonts/NotoSansSC-Regular-subset.ttf")[..];
    let glyph_id = swash::FontRef::from_index(font, 0).unwrap().charmap().map('\u{4e2d}');
    assert_ne!(glyph_id, 0);
    scene.fonts.push(octara_model::paint::FontFace { id: octara_model::paint::FontId(1), data: font.into(), index: 0 });
    let mut expected = Vec::new();
    for i in 0..200 {
        let available = if i % 2 == 0 { 14.0 } else { 26.0 };
        expected.push(if i % 2 == 0 { 30.0 } else { 20.0 });
        let baseline = (i * 40 + 8) as f32;
        let primitives = [1.0_f32, 12.0, 23.0].map(|x| {
            primitive(
                PrimKind::GlyphPrim,
                GlyphPayload {
                    rect: [x, baseline, x, baseline],
                    color: u32::MAX,
                    glyph_id: u32::from(glyph_id),
                    font_id: 0,
                    font_size: 9.0,
                },
            )
        });
        let page = scene.alloc_page(NO_SPATIAL_NODE, 0, [0., baseline - 8., 40., baseline + 4.], &primitives).unwrap();
        scene.paragraphs.push(ParagraphDesc {
            word_offset: scene.word_spans.len() as u32,
            word_count: 3,
            first_page_id: page.index(),
            max_width_px: available,
            line_height_px: 10.0,
            origin: [1.0, baseline],
            flags: PARAGRAPH_REFLOW,
            reveal_track_id: NO_TRACK,
            ..Default::default()
        });
        scene.word_spans.extend([1.0_f32, 12.0, 23.0].into_iter().enumerate().map(|(lane, x)| WordSpan {
            glyph_start: page.index() * 64 + lane as u32,
            glyph_count: 1,
            advance_px: 9.0,
            trailing_ws_px: 2.0,
            origin: [x, baseline],
            ..Default::default()
        }));
    }
    let readback = capture(context, &scene, 40, 40, 1.0).unwrap();
    assert_eq!(readback.paragraph_heights, expected);
    assert!(readback.rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 0));
}
