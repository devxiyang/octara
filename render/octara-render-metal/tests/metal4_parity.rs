#![cfg(any(target_os = "macos", target_os = "ios"))]

use objc2_metal::*;
use octara_core::model::paint::{FontFace, FontId, Image};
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

        let font = octara_render::fonts::cjk::REGULAR;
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

#[test]
fn phosphor_plus_icon_has_no_horizontal_ray_leak_to_left_edge() {
    use octara_core::model::{
        geometry::point,
        paint::{FillRule, LineCap, LineJoin, Path, PathCmd, PathStyle, Stroke, Transform},
    };

    objc2::rc::autoreleasepool(|_| {
        let Some([modern, baseline]) = backends() else { return };
        let m = |x, y| PathCmd::MoveTo(point(x, y));
        let l = |x, y| PathCmd::LineTo(point(x, y));
        let c = |x1, y1, x2, y2, x, y| PathCmd::CurveTo(point(x1, y1), point(x2, y2), point(x, y));
        // 1. Stroked Lucide-style `PLUS` (`M12 5v14` + `M5 12h14` on a 24x24 grid) with both Round and Butt caps,
        // tested across logical sizes, Retina 2x scale, and subpixel y offsets so scanlines hit exact stroke endpoints.
        let stroked_plus = Path::from_commands([m(12.0, 5.0), l(12.0, 19.0), m(5.0, 12.0), l(19.0, 12.0)]);
        for cap in [LineCap::Butt, LineCap::Round] {
            for (logical_size, display_scale, offset) in
                [(16u32, 2.0_f32, 0.0_f32), (16, 2.0, 0.25), (18, 2.0, 0.0), (24, 1.0, 0.5), (24, 2.0, 0.25), (36, 1.0, 0.0)]
            {
                let scale = logical_size as f32 / 24.0;
                let px_size = (logical_size as f32 * display_scale).round() as u32;
                let mut scene = GpuScene::new();
                let style = PathStyle::Stroke(Stroke {
                    width: 1.75,
                    cap,
                    join: LineJoin::Round,
                    miter_limit: 4.0,
                    dash: Default::default(),
                    dash_offset: 0.0,
                });
                let range = scene
                    .curves
                    .add_path(&stroked_plus, &style, Transform { xx: scale, xy: 0.0, yx: 0.0, yy: scale, x: offset, y: offset })
                    .expect("stroked plus curves");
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
                append(&mut scene, range.bounds, &[curve]);

                let [image, baseline_image] = [modern.clone(), baseline.clone()]
                    .map(|gpu| capture(gpu, &scene, px_size + 4, px_size + 4, display_scale, 0.0).unwrap());
                assert_eq!(image.rgba, baseline_image.rgba);
                let center = (px_size / 2) as usize;
                assert!(pixel(&image, center, center)[3] > 200, "center of stroked PLUS at {logical_size}@{display_scale}x must be solid");

                let x_max = ((px_size as f32) * (9.0 / 24.0)) as usize;
                let y_top_max = ((px_size as f32) * (9.0 / 24.0)) as usize;
                let y_bot_min = ((px_size as f32) * (15.0 / 24.0)).ceil() as usize;
                for x in 0..x_max {
                    for y in 0..y_top_max {
                        let p = pixel(&image, x, y);
                        assert_eq!(
                            p[3], 0,
                            "horizontal ray leak in upper-left quadrant of stroked PLUS({cap:?}, {logical_size}@{display_scale}x+{offset}) at ({x}, {y}): {p:?}"
                        );
                    }
                    for y in y_bot_min..px_size as usize {
                        let p = pixel(&image, x, y);
                        assert_eq!(
                            p[3], 0,
                            "horizontal ray leak in lower-left quadrant of stroked PLUS({cap:?}, {logical_size}@{display_scale}x+{offset}) at ({x}, {y}): {p:?}"
                        );
                    }
                }
            }
        }

        // 2. Filled Phosphor `PLUS` on its 256-unit grid, shifted by +0.5px so scanlines land on exact vertices (y=40, y=216).
        let plus = Path::from_commands([
            m(224.0, 128.0),
            c(224.0, 132.418, 220.418, 136.0, 216.0, 136.0),
            l(136.0, 136.0),
            l(136.0, 216.0),
            c(136.0, 220.418, 132.418, 224.0, 128.0, 224.0),
            c(123.582, 224.0, 120.0, 220.418, 120.0, 216.0),
            l(120.0, 136.0),
            l(40.0, 136.0),
            c(35.582, 136.0, 32.0, 132.418, 32.0, 128.0),
            c(32.0, 123.582, 35.582, 120.0, 40.0, 120.0),
            l(120.0, 120.0),
            l(120.0, 40.0),
            c(120.0, 35.582, 123.582, 32.0, 128.0, 32.0),
            c(132.418, 32.0, 136.0, 35.582, 136.0, 40.0),
            l(136.0, 120.0),
            l(216.0, 120.0),
            c(220.418, 120.0, 224.0, 123.582, 224.0, 128.0),
            PathCmd::Close,
        ]);
        for (size, offset) in [(16u32, 0.0_f32), (32, 0.5), (48, 0.0)] {
            let scale = size as f32 / 256.0;
            let mut scene = GpuScene::new();
            let range = scene
                .curves
                .add_path(
                    &plus,
                    &PathStyle::Fill(FillRule::NonZero),
                    Transform { xx: scale, xy: 0.0, yx: 0.0, yy: scale, x: offset, y: offset },
                )
                .expect("plus icon curves");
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
            append(&mut scene, range.bounds, &[curve]);

            let image = parity(
                &format!("Phosphor PLUS at {size}px+{offset}"),
                &[modern.clone(), baseline.clone()],
                &scene,
                [size + 2, size + 2],
                0.0,
            );
            let x_max = ((size as f32) * (104.0 / 256.0)) as usize;
            let y_top_max = ((size as f32) * (104.0 / 256.0)) as usize;
            let y_bot_min = ((size as f32) * (152.0 / 256.0)).ceil() as usize;
            for x in 0..x_max {
                for y in 0..y_top_max {
                    let p = pixel(&image, x, y);
                    assert_eq!(
                        p[3], 0,
                        "horizontal ray leak in upper-left quadrant of Phosphor PLUS({size}px+{offset}) at ({x}, {y}): {p:?}"
                    );
                }
                for y in y_bot_min..size as usize {
                    let p = pixel(&image, x, y);
                    assert_eq!(
                        p[3], 0,
                        "horizontal ray leak in lower-left quadrant of Phosphor PLUS({size}px+{offset}) at ({x}, {y}): {p:?}"
                    );
                }
            }
        }
    });
}

#[test]
fn parked_page_reattached_after_font_change_keeps_glyph_bindings() {
    use skrifa::MetadataProvider;

    objc2::rc::autoreleasepool(|_| {
        let Some([modern, baseline]) = backends() else { return };
        let font_bytes = octara_render::fonts::cjk::REGULAR;
        let font_ref = skrifa::FontRef::from_index(font_bytes, 0).unwrap();
        let mut glyphs = font_ref.charmap().mappings().map(|(_, g)| g.to_u32()).filter(|&g| g != 0);
        let glyph_a = glyphs.next().unwrap();
        let glyph_b = glyphs.next().unwrap();

        for gpu in [modern, baseline] {
            let mut scene = GpuScene::with_segment_allocator(gpu.page_allocator());
            scene.fonts.push(FontFace { id: FontId(901), data: font_bytes.into(), index: 0 }.into());
            let make_glyph = |glyph_id, x| {
                primitive(
                    PrimKind::GlyphPrim,
                    GlyphPayload { rect: [x, 40.0, x, 40.0], color: u32::MAX, glyph_id, font_id: 0, font_size: 28.0 },
                )
            };

            let parked_id = scene.alloc_page(0, u32::MAX, [4.0, 4.0, 44.0, 56.0], &[make_glyph(glyph_a, 8.0)]).unwrap();
            let visible_id = scene.alloc_page(0, u32::MAX, [48.0, 4.0, 92.0, 56.0], &[make_glyph(glyph_b, 52.0)]).unwrap();
            let desc = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    MTLPixelFormat::RGBA8Unorm_sRGB,
                    96,
                    64,
                    false,
                )
            };
            desc.setStorageMode(MTLStorageMode::Shared);
            desc.setUsage(MTLTextureUsage::RenderTarget);
            let target = gpu.device().newTextureWithDescriptor(&desc).unwrap();
            let mut state = WindowGpuState::new(gpu.clone()).unwrap();

            // Frame 1: park `parked_id` before first GPU upload; only `visible_id` renders.
            scene.replace_page_order(&[visible_id]).unwrap();
            state.update_scene(&scene).unwrap();
            state.encode(&target, FrameParameters::default()).unwrap();
            state.submit().unwrap();
            state.wait_for_frame().unwrap();

            // Frame 2: advance scene revision with a newer page, then re-attach `parked_id`
            // whose `page_revision` is OLDER than `state.page_data_revision`.
            let extra_id =
                scene.alloc_page(0, u32::MAX, [0.0, 56.0, 8.0, 62.0], &[solid([0.0, 56.0, 8.0, 62.0], [10, 20, 30, 255])]).unwrap();
            scene.replace_page_order(&[visible_id, extra_id]).unwrap();
            state.update_scene(&scene).unwrap();
            state.encode(&target, FrameParameters::default()).unwrap();
            state.submit().unwrap();
            state.wait_for_frame().unwrap();

            // Frame 3: re-attach `parked_id` (older page_revision!). Its glyph MUST bind & rasterize.
            scene.replace_page_order(&[parked_id, visible_id, extra_id]).unwrap();
            state.update_scene(&scene).unwrap();
            state.encode(&target, FrameParameters::default()).unwrap();
            state.submit().unwrap();
            state.wait_for_frame().unwrap();

            let mut rgba = vec![0u8; 96 * 64 * 4];
            unsafe {
                target.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                    std::ptr::NonNull::new(rgba.as_mut_ptr()).unwrap().cast(),
                    96 * 4,
                    MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: 96, height: 64, depth: 1 } },
                    0,
                );
            }
            let lit = (4..44).any(|x| (4..56).any(|y| rgba[(y * 96 + x) * 4 + 3] > 64));
            assert!(lit, "{:?}: re-attached parked page glyph 'A' must be rasterized and visible", gpu.submit_backend());
        }
    });
}

#[test]
fn incremental_cold_glyphs_rasterize_without_fence_race() {
    use skrifa::MetadataProvider;

    objc2::rc::autoreleasepool(|_| {
        let Some([modern, baseline]) = backends() else { return };
        let font_bytes = octara_render::fonts::cjk::REGULAR;
        let font_ref = skrifa::FontRef::from_index(font_bytes, 0).unwrap();
        let alphabet: Vec<u32> =
            font_ref.charmap().mappings().filter(|&(cp, _)| cp > 0x4e00).map(|(_, g)| g.to_u32()).filter(|&g| g != 0).take(36).collect();

        for gpu in [modern, baseline] {
            let mut scene = GpuScene::with_segment_allocator(gpu.page_allocator());
            scene.fonts.push(FontFace { id: FontId(902), data: font_bytes.into(), index: 0 }.into());
            let desc = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    MTLPixelFormat::RGBA8Unorm_sRGB,
                    256,
                    64,
                    false,
                )
            };
            desc.setStorageMode(MTLStorageMode::Shared);
            desc.setUsage(MTLTextureUsage::RenderTarget);
            let target = gpu.device().newTextureWithDescriptor(&desc).unwrap();
            let mut state = WindowGpuState::new(gpu.clone()).unwrap();

            // Stream 6 cold glyphs per frame across 6 consecutive frames without restarting the atlas,
            // exercising the Metal 4 allocate -> rasterize -> vertex/fragment fence chain on every frame.
            let mut rgba = vec![0u8; 256 * 64 * 4];
            for (batch_idx, chunk) in alphabet.chunks(6).enumerate() {
                let prims: Vec<Primitive> = chunk
                    .iter()
                    .enumerate()
                    .map(|(i, &glyph_id)| {
                        let x = 8.0 + (i as f32) * 38.0;
                        primitive(
                            PrimKind::GlyphPrim,
                            GlyphPayload { rect: [x, 42.0, x, 42.0], color: u32::MAX, glyph_id, font_id: 0, font_size: 28.0 },
                        )
                    })
                    .collect();
                let page = scene.alloc_page(0, u32::MAX, [0.0, 0.0, 256.0, 64.0], &prims).unwrap();
                scene.replace_page_order(&[page]).unwrap();
                state.update_scene(&scene).unwrap();
                state.encode(&target, FrameParameters::default()).unwrap();
                state.submit().unwrap();
                state.wait_for_frame().unwrap();

                unsafe {
                    target.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                        std::ptr::NonNull::new(rgba.as_mut_ptr()).unwrap().cast(),
                        256 * 4,
                        MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: 256, height: 64, depth: 1 } },
                        0,
                    );
                }
                for i in 0..chunk.len() {
                    let x0 = 8 + i * 38;
                    let lit = (x0..x0 + 34).any(|x| (4..56).any(|y| rgba[(y * 256 + x) * 4 + 3] > 64));
                    assert!(lit, "{:?}: cold glyph slot {i} in batch {batch_idx} rendered blank (fence race!)", gpu.submit_backend());
                }
            }
        }
    });
}
