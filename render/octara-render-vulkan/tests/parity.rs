#![cfg(any(target_os = "linux", target_os = "windows", target_os = "android"))]

use octara_core::model::image::Image;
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
            primitive(PrimKind::NativeCutout, CutoutPayload { rect: [8., 0., 17., 12.], radii: pack_half4([2.; 4]), ..Default::default() }),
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
fn stroked_plus_does_not_leak_horizontal_rays() {
    use octara_core::model::{
        geometry::point,
        paint::{LineCap, LineJoin, Path, PathCmd, PathStyle, Stroke, Transform},
    };

    let Some(context) = device() else { return };
    let plus = Path::from_commands([
        PathCmd::MoveTo(point(12.0, 5.0)),
        PathCmd::LineTo(point(12.0, 19.0)),
        PathCmd::MoveTo(point(5.0, 12.0)),
        PathCmd::LineTo(point(19.0, 12.0)),
    ]);
    for cap in [LineCap::Butt, LineCap::Round] {
        for (size, display_scale, offset) in
            [(16, 2.0, 0.0), (16, 2.0, 0.25), (18, 2.0, 0.0), (24, 1.0, 0.5), (24, 2.0, 0.25), (36, 1.0, 0.0)]
        {
            let mut scene = GpuScene::new();
            let style = PathStyle::Stroke(Stroke {
                width: 1.75,
                cap,
                join: LineJoin::Round,
                miter_limit: 4.0,
                dash: Default::default(),
                dash_offset: 0.0,
            });
            let scale = size as f32 / 24.0;
            let range =
                scene.curves.add_path(&plus, &style, Transform { xx: scale, yy: scale, xy: 0.0, yx: 0.0, x: offset, y: offset }).unwrap();
            let curve = primitive(
                PrimKind::AnalyticCurve,
                CurvePayload {
                    rect: range.bounds,
                    color: u32::MAX,
                    first_band: range.first_band,
                    band_count: range.band_count,
                    flags: range.flags,
                },
            );
            push(&mut scene, &[curve], range.bounds);

            let pixels = (size as f32 * display_scale) as u32;
            let image = capture(context.clone(), &scene, pixels + 4, pixels + 4, display_scale).unwrap();
            let center = pixels as usize / 2;
            assert!(pixel(&image, center, center)[3] > 200);
            for y in (0..pixels as usize * 3 / 8).chain((pixels as usize * 5).div_ceil(8)..pixels as usize) {
                for x in 0..pixels as usize * 3 / 8 {
                    assert_eq!(
                        pixel(&image, x, y)[3],
                        0,
                        "ray leak at ({x}, {y}) for {cap:?}, {size}px at {display_scale}x, offset {offset}"
                    );
                }
            }
        }
    }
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
            ..Default::default()
        },
        SpatialNode {
            parent: 0,
            depth: 1,
            track_offset_id: NO_TRACK,
            track_opacity_id: NO_TRACK,
            local_origin: [32.0, 4.0],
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
    let fixed = SpatialNode { parent: NO_SPATIAL_NODE, track_offset_id: NO_TRACK, track_opacity_id: NO_TRACK, ..Default::default() };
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
        ..Default::default()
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
    let font = &include_bytes!("../../octara-render/fonts/NotoSansSC-Regular-subset.ttf")[..];
    // The bundled font's cmap maps U+4E2D to glyph 351.
    let glyph_id = 351;
    scene.fonts.push(octara_core::model::paint::FontFace { id: octara_core::model::paint::FontId(1), data: font.into(), index: 0 }.into());
    let mut expected = Vec::new();
    for i in 0..200 {
        let available = if i % 2 == 0 { 14.0 } else { 26.0 };
        expected.push(if i % 2 == 0 { 30.0 } else { 20.0 });
        let baseline = (i * 40 + 8) as f32;
        let primitives = [1.0_f32, 12.0, 23.0].map(|x| {
            primitive(
                PrimKind::GlyphPrim,
                GlyphPayload { rect: [x, baseline, x, baseline], color: u32::MAX, glyph_id, font_id: 0, font_size: 9.0 },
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

#[test]
fn ten_thousand_cjk_glyphs_reuse_the_device_atlas_between_windows() {
    let Some(context) = device() else { return };
    let mut scene = GpuScene::new();
    let font = &include_bytes!("../../octara-render/fonts/NotoSansSC-Regular-subset.ttf")[..];
    scene
        .fonts
        .push(octara_core::model::paint::FontFace { id: octara_core::model::paint::FontId(0x434a4b), data: font.into(), index: 0 }.into());
    let bounds = [0.0, 0.0, 1200.0, 1200.0];
    let primitives: Vec<_> = (0..10_000)
        .map(|index| {
            let x = ((index % 100) * 12) as f32;
            let y = ((index / 100) * 12 + 10) as f32;
            primitive(
                PrimKind::GlyphPrim,
                GlyphPayload { rect: [x, y, x, y], color: u32::MAX, glyph_id: 351 + index % 8, font_id: 0, font_size: 10.0 },
            )
        })
        .collect();
    for page in primitives.chunks(PRIMS_PER_PAGE) {
        scene.alloc_page(NO_SPATIAL_NODE, 0, bounds, page).unwrap();
    }
    let cold = capture(context.clone(), &scene, 1200, 1200, 1.0).unwrap();
    assert_eq!(cold.feedback.visible_alpha_count, 10_000);
    assert_eq!(cold.feedback.glyph_miss_count, 8);
    assert!(cold.rgba.as_chunks::<4>().0.iter().filter(|pixel| pixel[3] > 32).count() > 100_000);
    let warm = capture(context.clone(), &scene, 1200, 1200, 1.0).unwrap();
    assert_eq!(warm.feedback.glyph_miss_count, 0);
    assert!(warm.rgba == cold.rgba, "warm glyph coverage differs from the cold atlas");

    let mut zoom = GpuScene::new();
    zoom.fonts.clone_from(&scene.fonts);
    let glyph = primitive(
        PrimKind::GlyphPrim,
        GlyphPayload { rect: [4.0, 68.0, 4.0, 68.0], color: u32::MAX, glyph_id: 351, font_id: 0, font_size: 72.0 },
    );
    zoom.alloc_page(NO_SPATIAL_NODE, 0, [0.0, 0.0, 84.0, 84.0], &[glyph]).unwrap();
    let analytical = capture(context.clone(), &zoom, 84, 84, 1.0).unwrap();
    assert_eq!(analytical.feedback.glyph_miss_count, 0);
    let alpha = analytical.rgba.as_chunks::<4>().0;
    assert!(alpha.iter().filter(|pixel| pixel[3] > 200).count() > 300);
    assert!(alpha.iter().any(|pixel| pixel[3] > 0 && pixel[3] < 255));

    use octara_core::model::memory::MemoryPressure;
    struct RestorePressure(Arc<GpuContext>);
    impl Drop for RestorePressure {
        fn drop(&mut self) {
            self.0.set_glyph_memory_pressure(MemoryPressure::Normal);
        }
    }
    let _restore = RestorePressure(context.clone());
    context.set_glyph_memory_pressure(MemoryPressure::Critical);
    let rebuilt = capture(context.clone(), &scene, 1200, 1200, 1.0).unwrap();
    assert_eq!(rebuilt.feedback.glyph_miss_count, 8);
    assert!(rebuilt.rgba == cold.rgba, "rebuilt glyph coverage differs from the cold atlas");
    assert_eq!(context.glyph_atlas_bytes(), 2048 * 2048);

    const GLYPHS_PER_FACE: u32 = 200;
    let mut pressure = GpuScene::new();
    let mut primitives = Vec::new();
    for face in 0..8_u32 {
        pressure.fonts.push(
            octara_core::model::paint::FontFace {
                id: octara_core::model::paint::FontId(0x4c525500 + u64::from(face)),
                data: font.into(),
                index: 0,
            }
            .into(),
        );
        for ordinal in 0..GLYPHS_PER_FACE {
            let index = face * GLYPHS_PER_FACE + ordinal;
            let x = ((index % 40) * 12) as f32;
            let y = ((index / 40) * 12 + 10) as f32;
            primitives.push(primitive(
                PrimKind::GlyphPrim,
                GlyphPayload { rect: [x, y, x, y], color: u32::MAX, glyph_id: 351 + ordinal, font_id: face, font_size: 10.0 },
            ));
        }
    }
    push(&mut pressure, &primitives, [0.0, 0.0, 480.0, 480.0]);
    let pressure_frame = capture(context.clone(), &pressure, 480, 480, 1.0).unwrap();
    assert_eq!(pressure_frame.feedback.glyph_miss_count, 1600);
    assert_eq!(context.glyph_atlas_bytes(), 2048 * 2048);
    let evicted = capture(context, &scene, 1200, 1200, 1.0).unwrap();
    assert_eq!(evicted.feedback.glyph_miss_count, 8);
    assert!(evicted.rgba == cold.rgba, "evicted glyph coverage differs from the cold atlas");
}

#[test]
fn vulkan_backdrops_filter_only_the_painter_prefix_inside_their_bounds() {
    let Some(context) = device() else { return };
    let mut scene = GpuScene::new();
    let bounds = [0.0, 0.0, 40.0, 20.0];
    scene.backdrop_parameters.push(BackdropParameters::default());
    let primitives = [
        primitive(
            PrimKind::SolidOpaque,
            SolidPayload { rect: [0., 0., 20., 20.], color: u32::from_le_bytes([0, 0, 255, 255]), ..Default::default() },
        ),
        primitive(
            PrimKind::SolidOpaque,
            SolidPayload { rect: [20., 0., 40., 20.], color: u32::from_le_bytes([0, 255, 0, 255]), ..Default::default() },
        ),
        primitive(
            PrimKind::BackdropEffect,
            BackdropPayload {
                rect: [0., 0., 30., 20.],
                color: u32::from_le_bytes([255, 0, 0, 255]),
                operation: 1,
                flags: 1,
                ..Default::default()
            },
        ),
        primitive(PrimKind::SolidOpaque, SolidPayload { rect: [2., 2., 8., 8.], color: u32::MAX, ..Default::default() }),
    ];
    scene.alloc_page(NO_SPATIAL_NODE, 0, bounds, &primitives).unwrap();
    let frame = capture(context.clone(), &scene, 40, 20, 1.0).unwrap();
    assert_eq!(pixel(&frame, 4, 4), [255, 255, 255, 255]);
    assert_eq!(pixel(&frame, 16, 10), [0, 0, 0, 255]);
    assert_eq!(pixel(&frame, 24, 10), [0, 0, 0, 255]);
    assert_eq!(pixel(&frame, 36, 10), [0, 255, 0, 255]);

    let mut blur = GpuScene::new();
    let primitives = [
        primitive(
            PrimKind::SolidOpaque,
            SolidPayload { rect: [0., 0., 20., 20.], color: u32::from_le_bytes([0, 0, 0, 255]), ..Default::default() },
        ),
        primitive(PrimKind::SolidOpaque, SolidPayload { rect: [20., 0., 40., 20.], color: u32::MAX, ..Default::default() }),
        primitive(PrimKind::BackdropEffect, BackdropPayload { rect: bounds, ..Default::default() }),
        primitive(
            PrimKind::BackdropEffect,
            BackdropPayload { rect: [8., 0., 32., 20.], radius: pack_half2([8.0, 0.0]), ..Default::default() },
        ),
        primitive(PrimKind::BackdropEffect, BackdropPayload { rect: bounds, ..Default::default() }),
    ];
    blur.alloc_page(NO_SPATIAL_NODE, 0, bounds, &primitives).unwrap();
    let frame = capture(context, &blur, 40, 20, 1.0).unwrap();
    assert_eq!(pixel(&frame, 4, 10), [0, 0, 0, 255]);
    assert_eq!(pixel(&frame, 36, 10), [255, 255, 255, 255]);
    assert!((30..230).contains(&pixel(&frame, 19, 10)[0]));
}

#[test]
fn embedded_color_glyphs_stay_colored_after_gpu_image_preparation() {
    let Some(context) = device() else { return };
    let mut scene = GpuScene::new();
    scene.fonts.push(
        octara_core::model::paint::FontFace { id: octara_core::model::paint::FontId(0x53424958), data: bitmap_font().into(), index: 0 }
            .into(),
    );
    let glyph = primitive(
        PrimKind::GlyphPrim,
        GlyphPayload { rect: [3.0, 7.0, 3.0, 7.0], color: u32::from_le_bytes([0, 255, 0, 255]), glyph_id: 1, font_id: 0, font_size: 16.0 },
    );
    push(&mut scene, &[glyph], [0.0, 0.0, 12.0, 12.0]);
    let frame = capture(context, &scene, 12, 12, 1.0).unwrap();
    assert_eq!(frame.feedback.glyph_miss_count, 0);
    assert_eq!(frame.feedback.visible_alpha_count, 1);
    channels(pixel(&frame, 3, 5), [230, 75, 30, 255], 1);
}

fn bitmap_font() -> Arc<[u8]> {
    const PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 2, 8, 6, 0, 0, 0, 114, 182, 13, 36, 0, 0, 0, 17,
        73, 68, 65, 84, 120, 156, 99, 120, 230, 45, 247, 31, 132, 25, 96, 12, 0, 82, 206, 9, 57, 74, 233, 55, 130, 0, 0, 0, 0, 73, 69, 78,
        68, 174, 66, 96, 130,
    ];
    let mut head = [0_u8; 54];
    head[..4].copy_from_slice(&0x10000_u32.to_be_bytes());
    head[12..16].copy_from_slice(&0x5f0f3cf5_u32.to_be_bytes());
    head[18..20].copy_from_slice(&1000_u16.to_be_bytes());
    let maxp = [0, 0, 0x50, 0, 0, 2];
    let mut sbix = Vec::new();
    sbix.extend_from_slice(&[0, 1, 0, 1, 0, 0, 0, 1, 0, 0, 0, 12]);
    sbix.extend_from_slice(&[0, 16, 0, 72]);
    sbix.extend_from_slice(&16_u32.to_be_bytes());
    sbix.extend_from_slice(&16_u32.to_be_bytes());
    sbix.extend_from_slice(&(24 + PNG.len() as u32).to_be_bytes());
    sbix.extend_from_slice(&[0; 4]);
    sbix.extend_from_slice(b"png ");
    sbix.extend_from_slice(PNG);

    let tables = [(b"head", head.as_slice()), (b"maxp", &maxp), (b"sbix", &sbix)];
    let mut bytes = vec![0_u8; 12 + 16 * tables.len()];
    bytes[..4].copy_from_slice(&0x10000_u32.to_be_bytes());
    bytes[4..6].copy_from_slice(&(tables.len() as u16).to_be_bytes());
    for (index, (tag, data)) in tables.into_iter().enumerate() {
        let offset = bytes.len() as u32;
        let entry = 12 + index * 16;
        bytes[entry..entry + 4].copy_from_slice(tag);
        bytes[entry + 8..entry + 12].copy_from_slice(&offset.to_be_bytes());
        bytes[entry + 12..entry + 16].copy_from_slice(&(data.len() as u32).to_be_bytes());
        bytes.extend_from_slice(data);
        bytes.resize(bytes.len().next_multiple_of(4), 0);
    }
    bytes.into()
}
