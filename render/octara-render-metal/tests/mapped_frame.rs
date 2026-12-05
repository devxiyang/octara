#![cfg(any(target_os = "macos", target_os = "ios"))]

use octara_core::model::{
    geometry::point,
    image::Image,
    paint::{FillRule, Path, PathStyle, Transform},
    theme::rgb,
};
use octara_render::frame::{pack_color, pack_half4};
use octara_render::{
    curves::CurveBuf,
    frame::{
        assets::{AssetResolver, CpuAssetResolver, ImageBindingSource},
        *,
    },
};
use octara_render_metal::{GpuContext, MetalFrameSession, SubmitBackend};

fn parity_scene(writer: &mut dyn FrameWriter, resolver: &mut dyn AssetResolver) {
    writer.push_transform(Transform2D::IDENTITY).unwrap();
    let skewed = writer.push_transform(Transform2D { m: [1.0, 0.25, -0.25, 1.0, 10.0, 5.0], ..Transform2D::IDENTITY }).unwrap();
    let shape = writer.push_clip_shape(ClipShape { rect: [0.0, 0.0, 64.0, 48.0], radii: [4.0; 4] }).unwrap();
    let mut clip = writer.push_clip_node(ClipNode { shape_id: shape, transform_id: skewed, ..ClipNode::default() }).unwrap();
    let broad = writer.push_clip_shape(ClipShape { rect: [0.0, 0.0, 80.0, 64.0], radii: [0.0; 4] }).unwrap();
    for _ in 0..10 {
        clip = writer.push_clip_node(ClipNode { shape_id: broad, parent_id: clip, ..ClipNode::default() }).unwrap();
    }

    let quad = DrawPayload::Quad(QuadDraw::default());
    for _ in 0..300 {
        writer.push_draw(DrawItem::new([0., 0., 80., 64.], CLIP_ROOT, 0, pack_color(rgb(0x224488)), quad)).unwrap();
    }
    writer.push_pass_op(PassOp::DrawSpan(0..300)).unwrap();
    writer
        .push_pass_op(PassOp::BeginGroup { rect: [4., 5., 70., 58.], opacity: 0.8, clip_chain_id: clip, target_format: 0, flags: 0 })
        .unwrap();

    let stop = |position, color| ParamRecord::GradientStop(GradientStop { position, color, ..GradientStop::default() });
    let first_stop = writer.push_param(stop(0.0, pack_half4([0.0, 0.0, 1.0, 1.0]))).unwrap();
    writer.push_param(stop(0.45, pack_half4([1.0, 1.0, 0.0, 1.0]))).unwrap();
    writer.push_param(stop(1.0, pack_half4([0.0, 1.0, 0.0, 1.0]))).unwrap();
    let param_offset = writer
        .push_param(ParamRecord::Gradient(GradientParam {
            geometry: [8.0, 5.0, 48.0, 40.0],
            kind: GRADIENT_LINEAR,
            first_stop,
            stop_count: 3,
            interpolation: GRADIENT_SPACE_LINEAR,
        }))
        .unwrap();
    writer
        .push_draw(DrawItem::new(
            [8., 7., 62., 53.],
            clip,
            0,
            pack_half4([1.0, 1.0, 1.0, 1.0]),
            DrawPayload::Quad(QuadDraw { param_offset, flags: QUAD_GRADIENT, radii: [3.0; 4], ..QuadDraw::default() }),
        ))
        .unwrap();
    writer.push_pass_op(PassOp::DrawSpan(300..301)).unwrap();

    writer
        .push_pass_op(PassOp::BackdropBlur {
            rect: [10.0, 11.0, 48.0, 38.0],
            sigma_px: 2.0,
            clip_chain_id: clip,
            tint: [0; 2],
            style: BackdropStyle::default(),
            flags: 0,
        })
        .unwrap();

    let shadow = writer
        .push_param(ParamRecord::Shadow(ShadowParam {
            offset: [1.0, 2.0],
            sigma: 2.0,
            spread: 1.0,
            color: pack_half4([0.0, 0.0, 0.0, 119.0 / 255.0]),
            ..ShadowParam::default()
        }))
        .unwrap();
    writer
        .push_draw(DrawItem::new(
            [12.0, 12.0, 37.0, 33.0],
            clip,
            0,
            pack_half4([0.0, 0.0, 0.0, 119.0 / 255.0]),
            DrawPayload::Quad(QuadDraw { param_offset: shadow, flags: QUAD_SHADOW, blur_sigma: 2.0, ..QuadDraw::default() }),
        ))
        .unwrap();

    let sample = Image::rgba(2, 2, [0xff, 0x80, 0x20, 0xff].repeat(4)).sample();
    let texture_slot = resolver.resolve_image(&ImageBindingSource::Pixels(sample)).unwrap().unwrap();
    writer.push_param(ParamRecord::VideoColor(VideoColorParam::default())).unwrap();
    writer
        .push_draw(DrawItem::new(
            [13., 14., 36., 32.],
            clip,
            0,
            pack_half4([1.0, 1.0, 1.0, 1.0]),
            DrawPayload::Image(ImageDraw { texture_slot, uv_max: [1.0; 2], ..ImageDraw::default() }),
        ))
        .unwrap();

    let path = Path::new().move_to(point(42.0, 25.0)).curve_to(point(54.0, 14.0), point(65.0, 30.0)).line_to(point(45.0, 44.0)).close();
    for offset in [0.0, 5.0] {
        let mut curves = CurveBuf::default();
        let curve = curves.add_path(&path, &PathStyle::Fill(FillRule::EvenOdd), Transform::translate(offset, offset)).unwrap();
        let range = writer.push_transient_curves(&curves.curves, &curves.bands, &curves.indices).unwrap();
        writer
            .push_draw(DrawItem::new(
                curve.bounds,
                clip,
                0,
                pack_color(rgb(0x336699)),
                DrawPayload::Curve(CurveDraw {
                    curve_space_id: CurveSpaceId::TRANSIENT,
                    first_band: range.start + curve.first_band,
                    band_count: curve.band_count,
                    fill_flags: curve.flags,
                    curve_bounds: curve.bounds,
                }),
            ))
            .unwrap();
    }
    writer
        .push_draw(DrawItem::new(
            [16., 17., 22., 24.],
            clip,
            0,
            [0; 2],
            DrawPayload::Cutout(CutoutDraw { radii: [2.0; 4], ..CutoutDraw::default() }),
        ))
        .unwrap();
    writer.push_pass_op(PassOp::DrawSpan(301..306)).unwrap();
    writer.push_pass_op(PassOp::EndGroup).unwrap();
}

#[test]
fn mapped_overflow_replays_and_matches_ram_pixels_with_no_staging_copy() {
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
            let mut session = MetalFrameSession::new(context).unwrap();
            let mut ram = RamFrameWriter::new([80.0, 64.0], 1.0);
            let mut resolver = CpuAssetResolver::default();
            parity_scene(&mut ram, &mut resolver);
            let ram = ram.finish().unwrap();
            let expected = session.capture(ram.view(), &resolver.finish()).unwrap();
            let ram_stats = session.last_recorded_stats().unwrap();
            assert!(ram_stats.upload_bytes > 0);
            assert_eq!(ram_stats.mapped_write_bytes, 0);

            let mut writer = session.mapped_writer([80.0, 64.0], 1.0).unwrap();
            parity_scene(&mut writer, &mut CpuAssetResolver::default());
            assert!(matches!(writer.finish(), Err(FrameError::SizeOverflow)));

            let mut writer = session.mapped_writer([80.0, 64.0], 1.0).unwrap();
            let mut resolver = CpuAssetResolver::default();
            parity_scene(&mut writer, &mut resolver);
            let mapped = writer.finish().unwrap();
            assert_eq!(mapped.header(), ram.view().header);
            let actual = session.capture_mapped(mapped, &resolver.finish()).unwrap();
            assert_eq!(actual.rgba(), expected.rgba(), "{backend:?}");
            let mapped_stats = session.last_recorded_stats().unwrap();
            assert_eq!(mapped_stats.upload_bytes, 0);
            assert_eq!(mapped_stats.mapped_write_bytes, ram_stats.upload_bytes);
            assert_eq!(mapped_stats.render_passes, ram_stats.render_passes);
            assert_eq!(mapped_stats.draw_calls, ram_stats.draw_calls);
        }
    });
}

#[test]
fn contiguous_solid_ui_draws_submit_in_one_metal_pass() {
    objc2::rc::autoreleasepool(|_| {
        let context = match GpuContext::system_default_frame() {
            Ok(context) => context,
            Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return,
            Err(error) => panic!("{error}"),
        };
        let mut session = MetalFrameSession::new(context).unwrap();
        let mut writer = RamFrameWriter::new([32.0, 24.0], 1.0);
        writer.push_transform(Transform2D::IDENTITY).unwrap();
        let payload = DrawPayload::Quad(QuadDraw::default());
        for x in [0.0, 8.0, 16.0, 24.0] {
            writer.push_draw(DrawItem::new([x, 0.0, x + 8.0, 24.0], CLIP_ROOT, 0, pack_color(rgb(0x0088ff)), payload)).unwrap();
        }
        writer.push_pass_op(PassOp::DrawSpan(0..4)).unwrap();
        let frame = writer.finish().unwrap();
        let capture = session.capture(frame.view(), &CpuAssetResolver::default().finish()).unwrap();
        let stats = session.last_recorded_stats().unwrap();
        assert_eq!(stats.render_passes, 1);
        assert_eq!(stats.draw_calls, 1);
        assert_eq!(capture.pixel(12, 10).unwrap()[3], 255);
    });
}
