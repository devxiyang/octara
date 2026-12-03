#![cfg(any(target_os = "macos", target_os = "ios"))]

use octara_render::frame::assets::FrameAssets;
use octara_render::frame::*;
use octara_render_metal::{GpuContext, MetalFrameSession, SubmitBackend};

#[test]
fn persistent_direct_capture_draws_nonzero_instance_offsets_in_painter_order() {
    objc2::rc::autoreleasepool(|_| {
        let backends = [SubmitBackend::Metal3, SubmitBackend::Metal4];
        for backend in backends {
            if backend == SubmitBackend::Metal4 && !SubmitBackend::metal4_available() {
                continue;
            }
            let context = match GpuContext::system_default_frame_with_backend(backend) {
                Ok(context) => context,
                Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => continue,
                Err(error) => panic!("{error}"),
            };
            let mut session = MetalFrameSession::new(context).unwrap();
            let mut writer = RamFrameWriter::new([16.0; 2], 1.0);
            let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
            for (bounds, color) in [([1.0, 1.0, 15.0, 15.0], [255, 0, 0, 255]), ([4.0, 4.0, 12.0, 12.0], [0, 0, 255, 255])] {
                writer
                    .push_draw(DrawItem::new(bounds, CLIP_ROOT, transform, packed_rgba(color), DrawPayload::Quad(QuadDraw::default())))
                    .unwrap();
            }
            writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
            writer.push_pass_op(PassOp::DrawSpan(1..2)).unwrap();
            let frame = writer.finish().unwrap();
            for _ in 0..3 {
                let capture = session.capture(frame.view(), &FrameAssets::default()).unwrap();
                assert_eq!(capture.pixel(0, 0), Some([0; 4]), "{backend:?}");
                assert_eq!(capture.pixel(2, 2), Some([255, 0, 0, 255]), "{backend:?}");
                assert_eq!(capture.pixel(8, 8), Some([0, 0, 255, 255]), "{backend:?}");
            }
        }
    });
}

#[test]
fn nested_group_opacity_and_ordered_backdrops_use_the_current_prefix() {
    objc2::rc::autoreleasepool(|_| {
        let context = match GpuContext::system_default_frame() {
            Ok(context) => context,
            Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return,
            Err(error) => panic!("{error}"),
        };
        let mut session = MetalFrameSession::new(context).unwrap();
        let mut writer = RamFrameWriter::new([32.0; 2], 1.0);
        let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
        let draw = |writer: &mut RamFrameWriter, bounds, color| {
            let id = writer.push_draw(DrawItem::new(bounds, CLIP_ROOT, transform, color, DrawPayload::Quad(QuadDraw::default()))).unwrap();
            writer.push_pass_op(PassOp::DrawSpan(id..id + 1)).unwrap();
        };
        let blur = |writer: &mut RamFrameWriter, rect, style| {
            writer
                .push_pass_op(PassOp::BackdropBlur { rect, sigma_px: 1.0, clip_chain_id: CLIP_ROOT, tint: [0; 2], style, flags: 0 })
                .unwrap();
        };
        let gray = BackdropStyle { saturation: 0.0, ..BackdropStyle::default() };
        writer
            .push_pass_op(PassOp::BeginGroup {
                rect: [4., 4., 16., 16.],
                opacity: 0.5,
                clip_chain_id: CLIP_ROOT,
                target_format: 0,
                flags: 0,
            })
            .unwrap();
        draw(&mut writer, [4., 4., 16., 16.], pack_half4([1.0, 0.0, 0.0, 1.0]));
        blur(&mut writer, [6., 6., 14., 14.], gray);
        draw(&mut writer, [8., 8., 12., 12.], pack_half4([0.0, 0.0, 1.0, 1.0]));
        blur(&mut writer, [9., 9., 11., 11.], gray);
        writer.push_pass_op(PassOp::EndGroup).unwrap();
        let frame = writer.finish().unwrap();
        let output = session.capture(frame.view(), &FrameAssets::default()).unwrap();
        assert_eq!(output.pixel(1, 1), Some([0; 4]));
        let outer = output.pixel(5, 5).unwrap();
        assert!(outer[0] > 252 && outer[1] == 0 && outer[2] == 0 && outer[3].abs_diff(128) <= 1, "{outer:?}");
        let first = output.pixel(7, 7).unwrap();
        let second = output.pixel(10, 10).unwrap();
        assert!(first[0].abs_diff(first[1]) <= 1 && first[1].abs_diff(first[2]) <= 1, "{first:?}");
        assert!(second[0].abs_diff(second[1]) <= 1 && second[1].abs_diff(second[2]) <= 1, "{second:?}");
        assert!(second[0] + 10 < first[0] && second[3].abs_diff(128) <= 1, "{first:?} {second:?}");
    });
}

#[test]
fn native_cutout_erases_parent_color_through_an_isolated_group() {
    objc2::rc::autoreleasepool(|_| {
        let context = match GpuContext::system_default_frame() {
            Ok(context) => context,
            Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return,
            Err(error) => panic!("{error}"),
        };
        let mut session = MetalFrameSession::new(context).unwrap();
        let mut writer = RamFrameWriter::new([32.0; 2], 1.0);
        writer.push_transform(Transform2D::IDENTITY).unwrap();
        let draw = |writer: &mut RamFrameWriter, bounds, color, payload| {
            let id = writer.push_draw(DrawItem::new(bounds, CLIP_ROOT, 0, color, payload)).unwrap();
            writer.push_pass_op(PassOp::DrawSpan(id..id + 1)).unwrap();
        };
        let quad = DrawPayload::Quad(QuadDraw::default());
        draw(&mut writer, [0., 0., 32., 32.], pack_half4([1.0, 0.0, 0.0, 1.0]), quad);
        writer
            .push_pass_op(PassOp::BeginGroup {
                rect: [5., 5., 25., 25.],
                opacity: 1.0,
                clip_chain_id: CLIP_ROOT,
                target_format: 0,
                flags: 0,
            })
            .unwrap();
        let cutout = DrawPayload::Cutout(CutoutDraw { radii: [3.0; 4], depth: 0.0, flags: 0 });
        draw(&mut writer, [8., 8., 24., 24.], [0; 2], cutout);
        draw(&mut writer, [13., 13., 19., 19.], pack_half4([0.0, 0.0, 1.0, 1.0]), quad);
        writer.push_pass_op(PassOp::EndGroup).unwrap();
        let frame = writer.finish().unwrap();
        let picture = session.capture(frame.view(), &FrameAssets::default()).unwrap();
        assert_eq!(picture.pixel(4, 4), Some([255, 0, 0, 255]));
        assert_eq!(picture.pixel(10, 10), Some([0; 4]));
        assert_eq!(picture.pixel(16, 16), Some([0, 0, 255, 255]));
    });
}

#[test]
fn cold_upload_and_warm_sampling_match_across_sessions() {
    use octara_core::model::paint::{FontFace, FontId};
    use octara_render::frame::assets::{AssetResolver, FontInstanceKey, GlyphBinding, GlyphHintMode, GlyphRequest, HintSpec};
    use skrifa::MetadataProvider;

    objc2::rc::autoreleasepool(|_| {
        for backend in [SubmitBackend::Metal3, SubmitBackend::Metal4] {
            if backend == SubmitBackend::Metal4 && !SubmitBackend::metal4_available() {
                continue;
            }
            let context = match GpuContext::system_default_frame_with_backend(backend) {
                Ok(context) => context,
                Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => continue,
                Err(error) => panic!("{error}"),
            };
            let policy = context.frame_assets(1);
            let bytes = octara_render::fonts::cjk::REGULAR;
            let glyph = skrifa::FontRef::from_index(bytes, 0).unwrap().charmap().map('\u{4e2d}').unwrap().to_u32();
            let font = FontInstanceKey {
                face: FontFace { id: FontId(940), data: bytes.into(), index: 0 },
                coords: Vec::new(),
                embolden: false,
                skew: 0.0,
            };
            let build = |cold: bool| {
                let mut assets = policy.begin_sync().unwrap();
                let GlyphBinding::Atlas { page, uv, pixel, .. } = assets
                    .resolve_glyph(
                        &font,
                        GlyphRequest::pixel_aligned(glyph, HintSpec { ppem_px: 26, subpixel_x: 0, mode: GlyphHintMode::None }),
                    )
                    .unwrap()
                else {
                    panic!("expected a Metal atlas binding");
                };
                let assets = assets.finish();
                assert_eq!(assets.assets.glyph_uploads().len(), usize::from(cold), "{backend:?}");
                let mut writer = RamFrameWriter::new([32.0; 2], 1.0);
                writer.push_transform(Transform2D::IDENTITY).unwrap();
                writer
                    .push_draw(DrawItem::new(
                        [2., 2., 2. + pixel.size[0] as f32, 2. + pixel.size[1] as f32],
                        CLIP_ROOT,
                        0,
                        pack_half4([1.0, 1.0, 1.0, 1.0]),
                        DrawPayload::Glyph(GlyphDraw { atlas_page: page, uv_min: [uv[0], uv[1]], uv_max: [uv[2], uv[3]], flags: 0 }),
                    ))
                    .unwrap();
                writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
                (writer.finish().unwrap(), assets)
            };
            let mut first = MetalFrameSession::new(context.clone()).unwrap();
            let (cold, prepared) = build(true);
            let cold = first.capture_prepared(cold.view(), prepared).unwrap();
            let stats = first.last_recorded_stats().unwrap();
            assert_eq!((stats.glyph_upload_passes, stats.render_passes), (1, 1));
            assert!((2..30).any(|y| (2..30).any(|x| cold.pixel(x, y).unwrap()[3] > 200)), "{backend:?} glyph cells were blank");
            assert_eq!(policy.resident_pages().len(), 1);
            // The driver can add page metadata to the 4 MiB R8 texture payload.
            assert!(context.glyph_atlas_bytes() >= 4 * 1024 * 1024);
            let mut second = MetalFrameSession::new(context.clone()).unwrap();
            let (warm, prepared) = build(false);
            let warm = second.capture_prepared(warm.view(), prepared).unwrap();
            let stats = second.last_recorded_stats().unwrap();
            assert_eq!((stats.glyph_upload_passes, stats.render_passes), (0, 1));
            for y in 0..32 {
                for x in 0..32 {
                    assert_eq!(cold.pixel(x, y), warm.pixel(x, y), "{backend:?} at ({x}, {y})");
                }
            }
            use octara_core::model::memory::MemoryPressure;
            context.set_glyph_memory_pressure(MemoryPressure::Critical);
            assert_eq!(context.glyph_atlas_bytes(), 0);
            context.set_glyph_memory_pressure(MemoryPressure::Normal);
            let (again, prepared) = build(true);
            let rebuilt = second.capture_prepared(again.view(), prepared).unwrap();
            assert_eq!(rebuilt.pixel(16, 16), cold.pixel(16, 16));
        }
    });
}

#[test]
fn a_rotated_ancestor_beyond_eight_inline_clips_masks_the_draw() {
    objc2::rc::autoreleasepool(|_| {
        let context = match GpuContext::system_default_frame() {
            Ok(context) => context,
            Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return,
            Err(error) => panic!("{error}"),
        };
        let mut session = MetalFrameSession::new(context).unwrap();
        let mut writer = RamFrameWriter::new([32.0; 2], 1.0);
        let identity = writer.push_transform(Transform2D::IDENTITY).unwrap();
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let rotated = writer.push_transform(Transform2D { m: [s, s, -s, s, 16.0, 16.0], ..Transform2D::IDENTITY }).unwrap();
        let rounded = writer.push_clip_shape(ClipShape { rect: [-7.0, -7.0, 7.0, 7.0], radii: [2.0; 4] }).unwrap();
        let wide = writer.push_clip_shape(ClipShape { rect: [0.0, 0.0, 32.0, 32.0], radii: [0.0; 4] }).unwrap();
        let mut clip =
            writer.push_clip_node(ClipNode { parent_id: CLIP_ROOT, shape_id: rounded, transform_id: rotated, flags: 0 }).unwrap();
        for _ in 0..10 {
            clip = writer.push_clip_node(ClipNode { parent_id: clip, shape_id: wide, transform_id: identity, flags: 0 }).unwrap();
        }
        writer
            .push_draw(DrawItem::new(
                [0.0, 0.0, 32.0, 32.0],
                clip,
                identity,
                pack_half4([1.0, 1.0, 1.0, 1.0]),
                DrawPayload::Quad(QuadDraw::default()),
            ))
            .unwrap();
        writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
        let frame = writer.finish().unwrap();
        let picture = session.capture(frame.view(), &FrameAssets::default()).unwrap();
        assert_eq!(picture.pixel(16, 16), Some([255; 4]));
        let stats = session.last_recorded_stats().unwrap();
        assert_eq!((stats.clip_mask_passes, stats.render_passes), (1, 2));
        assert_eq!(picture.pixel(8, 8), Some([0; 4]));
    });
}

#[test]
fn group_inherited_clip_applies_fractional_edge_coverage_once() {
    objc2::rc::autoreleasepool(|_| {
        let context = match GpuContext::system_default_frame() {
            Ok(context) => context,
            Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return,
            Err(error) => panic!("{error}"),
        };
        let mut session = MetalFrameSession::new(context).unwrap();
        let make = |grouped| {
            let mut writer = RamFrameWriter::new([16.0; 2], 1.0);
            writer.push_transform(Transform2D::IDENTITY).unwrap();
            let shape = writer.push_clip_shape(ClipShape { rect: [4.75, 2.0, 14.0, 14.0], radii: [0.0; 4] }).unwrap();
            let clip = writer.push_clip_node(ClipNode { shape_id: shape, ..ClipNode::default() }).unwrap();
            if grouped {
                writer
                    .push_pass_op(PassOp::BeginGroup {
                        rect: [4.0, 2.0, 14.0, 14.0],
                        opacity: 1.0,
                        clip_chain_id: clip,
                        target_format: 0,
                        flags: 0,
                    })
                    .unwrap();
            }
            writer
                .push_draw(DrawItem::new(
                    [0.0, 0.0, 16.0, 16.0],
                    clip,
                    0,
                    pack_half4([1.0, 1.0, 1.0, 1.0]),
                    DrawPayload::Quad(QuadDraw::default()),
                ))
                .unwrap();
            writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
            if grouped {
                writer.push_pass_op(PassOp::EndGroup).unwrap();
            }
            writer.finish().unwrap()
        };
        let flat = session.capture(make(false).view(), &FrameAssets::default()).unwrap();
        let group = session.capture(make(true).view(), &FrameAssets::default()).unwrap();
        let covered = flat.pixel(4, 8).unwrap()[3];
        assert!(covered.abs_diff(64) <= 1, "fractional cover: {covered}");
        assert!(group.pixel(4, 8).unwrap()[3].abs_diff(covered) <= 1);
    });
}

#[test]
fn pointwise_fetch_and_large_kawase_blur_preserve_pixels_outside_the_effect() {
    objc2::rc::autoreleasepool(|_| {
        let context = match GpuContext::system_default_frame() {
            Ok(context) => context,
            Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return,
            Err(error) => panic!("{error}"),
        };
        let mut session = MetalFrameSession::new(context).unwrap();
        for (sigma, expected_passes) in [(0.0, 2), (6.0, 5)] {
            let mut writer = RamFrameWriter::new([96.0, 24.0], 1.0);
            writer.push_transform(Transform2D::IDENTITY).unwrap();
            let quad = DrawPayload::Quad(QuadDraw::default());
            writer.push_draw(DrawItem::new([0.0, 0.0, 48.0, 24.0], CLIP_ROOT, 0, pack_half4([1.0, 0.0, 0.0, 1.0]), quad)).unwrap();
            writer.push_draw(DrawItem::new([48.0, 0.0, 96.0, 24.0], CLIP_ROOT, 0, pack_half4([1.0, 1.0, 1.0, 1.0]), quad)).unwrap();
            writer.push_pass_op(PassOp::DrawSpan(0..2)).unwrap();
            writer
                .push_pass_op(PassOp::BackdropBlur {
                    rect: [35.0, 3.0, 60.0, 21.0],
                    sigma_px: sigma,
                    clip_chain_id: CLIP_ROOT,
                    tint: [0; 2],
                    style: BackdropStyle { saturation: 0.0, ..BackdropStyle::default() },
                    flags: 0,
                })
                .unwrap();
            let frame = writer.finish().unwrap();
            let picture = session.capture(frame.view(), &FrameAssets::default()).unwrap();
            assert_eq!(picture.pixel(25, 12), Some([255, 0, 0, 255]));
            assert_eq!(picture.pixel(75, 12), Some([255; 4]));
            let [r, g, b, alpha] = picture.pixel(46, 12).unwrap();
            assert!(r.abs_diff(g) <= 1 && r.abs_diff(b) <= 1 && alpha == 255);
            if sigma > 0.0 {
                assert!((140..245).contains(&r), "Kawase sample did not mix the painter prefix: {r}");
            }
            assert_eq!(session.last_recorded_stats().unwrap().render_passes, expected_passes);
        }
    });
}

fn packed_rgba([r, g, b, a]: [u8; 4]) -> octara_render::frame::PackedColor {
    octara_render::frame::pack_color(octara_core::model::theme::Color::from_rgba8(r, g, b, a))
}
