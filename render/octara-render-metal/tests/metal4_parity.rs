#![cfg(any(target_os = "macos", target_os = "ios"))]

use objc2_metal::*;
use octara_model::paint::{FontFace, FontId, Image};
use octara_render::{
    abi::*,
    curves::CURVE_FILL_EVEN_ODD,
    pages::{GpuScene, SceneTexture},
};
use octara_render_metal::{FrameParameters, GpuContext, Readback, SubmitBackend, WindowGpuState, capture};
use std::{sync::Arc, time::Duration};

type Primitive = (PrimHeader, PrimPayload);

fn backends() -> Option<[Arc<GpuContext>; 2]> {
    if !SubmitBackend::metal4_available() {
        return None;
    }
    let modern = match GpuContext::system_default() {
        Ok(gpu) => gpu,
        Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return None,
        Err(error) => panic!("{error}"),
    };
    assert_eq!(modern.submit_backend(), SubmitBackend::Metal4);
    let baseline = GpuContext::system_default_with_backend(SubmitBackend::Metal3).unwrap();
    assert_eq!(baseline.submit_backend(), SubmitBackend::Metal3);
    Some([modern, baseline])
}

fn primitive(kind: PrimKind, payload: impl Into<PrimPayload>) -> Primitive {
    (PrimHeader::new(kind, 0, 0, 0), payload.into())
}

fn solid(rect: [f32; 4], color: [u8; 4]) -> Primitive {
    primitive(PrimKind::SolidOpaque, SolidPayload { rect, color: u32::from_le_bytes(color), ..Default::default() })
}

fn append(scene: &mut GpuScene, bounds: [f32; 4], primitives: &[Primitive]) {
    for page in primitives.chunks(PRIMS_PER_PAGE) {
        scene.alloc_page(0, u32::MAX, bounds, page).unwrap();
    }
}

fn parity(name: &str, backends: &[Arc<GpuContext>; 2], scene: &GpuScene, [width, height]: [u32; 2], seconds: f64) -> Readback {
    let [modern, baseline] = backends.each_ref().map(|gpu| capture(gpu.clone(), scene, width, height, 1.0, seconds).unwrap());
    assert_eq!(modern.rgba.len(), baseline.rgba.len());
    let max_channel_diff = modern.rgba.iter().zip(&baseline.rgba).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
    assert_eq!(max_channel_diff, 0, "{name}");
    assert_eq!(modern.frame.render_executions, baseline.frame.render_executions, "{name}");
    assert_eq!(modern.feedback.indirect_draw_count, baseline.feedback.indirect_draw_count, "{name}");
    assert_eq!(modern.feedback.visible_opaque_count, baseline.feedback.visible_opaque_count, "{name}");
    assert_eq!(modern.feedback.visible_alpha_count, baseline.feedback.visible_alpha_count, "{name}");
    modern
}

fn pixel(image: &Readback, x: usize, y: usize) -> [u8; 4] {
    image.rgba.as_chunks::<4>().0[y * image.width as usize + x]
}

#[test]
fn bindless_image_batch_has_identical_pixels_and_one_draw() {
    objc2::rc::autoreleasepool(|_| {
        let Some(backends) = backends() else { return };
        let mut scene = GpuScene::new();
        let mut primitives = Vec::new();
        for index in 0..100_u8 {
            let color = [index * 2, 255 - index * 2, 40, 255];
            scene.textures.push(SceneTexture::Pixels(Image::rgba(2, 2, color.repeat(4)).sample()));
            let x = f32::from(index) * 2.0;
            primitives.push(primitive(
                PrimKind::SolidOpaque,
                SolidPayload { rect: [x, 0.0, x + 2.0, 4.0], color: u32::MAX, texture: u32::from(index), ..Default::default() },
            ));
        }
        append(&mut scene, [0.0, 0.0, 200.0, 4.0], &primitives);
        let result = parity("100 bindless textures", &backends, &scene, [200, 4], 0.0);
        assert_eq!(result.feedback.indirect_draw_count, 1);
        assert_eq!(result.feedback.visible_opaque_count, 100);
        for index in 0..100_u8 {
            assert_eq!(pixel(&result, usize::from(index) * 2 + 1, 2), [index * 2, 255 - index * 2, 40, 255]);
        }
    });
}

fn backdrop(rect: [f32; 4], radius: f32, color: [u8; 4]) -> Primitive {
    primitive(
        PrimKind::BackdropEffect,
        BackdropPayload { rect, color: u32::from_le_bytes(color), radius: pack_half2([radius, 0.0]), operation: 0, flags: 0 },
    )
}

#[test]
fn native_cutout_depth_programmable_blend_and_both_blurs_match() {
    objc2::rc::autoreleasepool(|_| {
        let Some(backends) = backends() else { return };
        let bounds = [0.0, 0.0, 96.0, 64.0];
        let mut scene = GpuScene::new();
        scene.flags = SCENE_HAS_NATIVE_CUTOUT;
        append(
            &mut scene,
            bounds,
            &[
                solid(bounds, [0, 0, 0, 255]),
                solid([14.0, 0.0, 18.0, 32.0], [255; 4]),
                backdrop([5.0, 4.0, 28.0, 28.0], 5.0, [0; 4]),
                solid([20.0, 0.0, 22.0, 32.0], [255, 0, 0, 255]),
                backdrop([46.0, 36.0, 92.0, 60.0], 0.0, [255, 255, 255, 128]),
                primitive(
                    PrimKind::NativeCutout,
                    CutoutPayload { rect: [38.0, 4.0, 44.0, 28.0], radii: pack_half4([2.0; 4]), ..Default::default() },
                ),
            ],
        );
        let output = parity("Depth16, tile blur, programmable blend, and cutout", &backends, &scene, [96, 64], 0.0);
        let blurred = pixel(&output, 18, 12);
        assert!(blurred[0] > 25 && blurred[0] < 230 && blurred[0] == blurred[1] && blurred[1] == blurred[2], "{blurred:?}");
        assert_eq!(pixel(&output, 20, 12), [255, 0, 0, 255]);
        assert_eq!(pixel(&output, 40, 12), [0; 4]);
        assert!(pixel(&output, 66, 48)[0] > 160);

        append(&mut scene, bounds, &[backdrop([4.0, 32.0, 92.0, 61.0], 18.0, [0; 4])]);
        let large = parity("Dual Kawase blur", &backends, &scene, [96, 64], 0.0);
        assert_ne!(large.rgba, output.rgba);
    });
}

#[test]
fn gpu_motion_reflow_glyph_atlas_and_analytic_curves_match() {
    objc2::rc::autoreleasepool(|_| {
        let Some(backends) = backends() else { return };
        let mut scene = GpuScene::new();
        scene.tracks.push(MotionTrack { kind: MOTION_CUBIC_BEZIER, duration_s: 1.0, to: [16.0, 0.0, 0.0, 0.0], ..Default::default() });
        scene.spatial_nodes.push(SpatialNode { track_offset_id: 0, ..Default::default() });
        scene.spatial_nodes.push(SpatialNode::default());
        append(&mut scene, [0.0, 1.0, 8.0, 9.0], &[solid([0.0, 1.0, 8.0, 9.0], [255, 0, 0, 255])]);

        let font = octara_fonts::cjk::REGULAR;
        scene.fonts.push(FontFace { id: FontId(0x5061_7269_7479), data: font.into(), index: 0 }.into());
        let glyphs = [1.0_f32, 12.0, 23.0].map(|x| {
            let mut glyph = primitive(
                PrimKind::GlyphPrim,
                GlyphPayload { rect: [x, 24.0, x, 24.0], color: u32::MAX, glyph_id: 351, font_id: 0, font_size: 9.0 },
            );
            glyph.0.spatial_id = 1;
            glyph
        });
        let page = scene.alloc_page(1, u32::MAX, [0.0, 16.0, 48.0, 56.0], &glyphs).unwrap();
        scene.paragraphs.push(ParagraphDesc {
            word_count: 3,
            first_page_id: page.index(),
            max_width_px: 14.0,
            line_height_px: 10.0,
            origin: [1.0, 24.0],
            flags: PARAGRAPH_REFLOW,
            ..Default::default()
        });
        scene.word_spans.extend([1.0_f32, 12.0, 23.0].into_iter().enumerate().map(|(lane, x)| WordSpan {
            glyph_start: page.index() * 64 + lane as u32,
            glyph_count: 1,
            advance_px: 9.0,
            trailing_ws_px: 2.0,
            origin: [x, 24.0],
            ..Default::default()
        }));

        let vertices = [[27.0, 31.0], [40.0, 31.0], [40.0, 56.0], [27.0, 56.0]];
        let curves = std::array::from_fn::<_, 4, _>(|index| {
            let start = vertices[index];
            let end = vertices[(index + 1) % vertices.len()];
            let control = [(start[0] + end[0]) * 0.5, (start[1] + end[1]) * 0.5];
            QuadraticBezier { start, control, end, ..Default::default() }
        });
        let range = scene.curves.append_curves(&curves, CURVE_FILL_EVEN_ODD).unwrap();
        let mut curve = primitive(
            PrimKind::AnalyticCurve,
            CurvePayload {
                rect: range.bounds,
                color: u32::MAX,
                first_band: range.first_band,
                band_count: range.band_count,
                flags: range.flags,
            },
        );
        curve.0.spatial_id = 1;
        scene.alloc_page(1, u32::MAX, range.bounds, &[curve]).unwrap();

        let outset = parity("GPU word expansion, glyph rasterization, and curves", &backends, &scene, [64, 64], 0.0);
        assert_eq!(outset.feedback.glyph_miss_count, 1);
        assert_eq!(pixel(&outset, 2, 2), [255, 0, 0, 255]);
        assert_eq!(pixel(&outset, 34, 38), [255; 4]);
        assert!((38..50).any(|y| (0..12).any(|x| pixel(&outset, x, y)[3] > 0)), "the third word must reflow to the third line");

        let settled = parity("GPU motion and reflow after the animation", &backends, &scene, [64, 64], 1.0);
        assert_eq!(pixel(&settled, 2, 2), [0; 4]);
        assert_eq!(pixel(&settled, 18, 2), [255, 0, 0, 255]);
    });
}

#[test]
fn metal4_allocator_capacity_holds_over_256_warm_frames() {
    let Some([modern, baseline]) = backends() else { return };
    let measure = |gpu: Arc<GpuContext>| {
        let backend = gpu.submit_backend();
        let mut scene = GpuScene::with_segment_allocator(gpu.page_allocator());
        let rect = [0.0, 0.0, 96.0, 64.0];
        append(&mut scene, rect, &[solid(rect, [30, 60, 90, 255])]);
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(MTLPixelFormat::RGBA8Unorm_sRGB, 96, 64, false)
        };
        desc.setStorageMode(MTLStorageMode::Shared);
        desc.setUsage(MTLTextureUsage::RenderTarget);
        let target = gpu.device().newTextureWithDescriptor(&desc).unwrap();
        let mut state = WindowGpuState::new(gpu).unwrap();
        state.update_scene(&scene).unwrap();
        let draw = |state: &mut WindowGpuState| {
            objc2::rc::autoreleasepool(|_| {
                let encode = state.encode(&target, FrameParameters::default()).unwrap().encode;
                state.submit().unwrap();
                let timing = state.wait_for_frame().unwrap();
                let elapsed = Duration::try_from_secs_f64(timing.gpu_end_s - timing.gpu_start_s).unwrap();
                assert!(!elapsed.is_zero());
                (encode, elapsed)
            })
        };
        for _ in 0..32 {
            draw(&mut state);
        }
        let reserved = state.command_allocator_bytes();
        if backend == SubmitBackend::Metal4 {
            assert!(reserved.unwrap().into_iter().all(|size| size != 0));
        } else {
            assert_eq!(reserved, None);
        }
        let mut encode = [Duration::ZERO; 256];
        let mut total_gpu = [Duration::ZERO; 256];
        for (cpu, gpu) in encode.iter_mut().zip(&mut total_gpu) {
            (*cpu, *gpu) = draw(&mut state);
            assert_eq!(state.command_allocator_bytes(), reserved, "the command allocator grew after the warmup");
        }
        encode.sort_unstable();
        total_gpu.sort_unstable();
        println!("{backend:?} 256 warm frames: CPU P50 {:?}, GPU P50 {:?}, allocator bytes {reserved:?}", encode[128], total_gpu[128]);
    };
    measure(modern);
    measure(baseline);
}

#[test]
fn capture_picture_outputs_straight_alpha_on_translucent_rounded_cards() {
    objc2::rc::autoreleasepool(|_| {
        let Some([modern, baseline]) = backends() else { return };
        for gpu in [modern, baseline] {
            let mut scene = GpuScene::new();
            let rect = [8.0, 8.0, 56.0, 56.0];
            let card = QuadPayload {
                rect,
                color: u32::from_le_bytes([255, 255, 255, 251]),
                radius_and_border: pack_half2([12.0, 0.0]),
                ..QuadPayload::default()
            };
            append(&mut scene, rect, &[primitive(PrimKind::RoundedQuad, card)]);
            let picture = gpu.capture_picture(&scene, 64, 64, 1.0, 0.0).unwrap();
            assert_eq!(picture.pixel(0, 0), Some([0, 0, 0, 0]));
            assert_eq!(picture.pixel(32, 32), Some([255, 255, 255, 251]));
            let mut partial_corner_pixels = 0usize;
            for y in 8..20 {
                for x in 8..20 {
                    let [r, g, b, a] = picture.pixel(x, y).unwrap();
                    if a > 0 && a < 251 {
                        partial_corner_pixels += 1;
                        assert!(
                            r >= 248 && g >= 248 && b >= 248,
                            "expected straight-alpha white on rounded corner ({x},{y}), got [{r},{g},{b},{a}]"
                        );
                    }
                }
            }
            assert!(partial_corner_pixels > 0, "expected anti-aliased rounded corner pixels");
        }
    });
}
