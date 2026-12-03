use super::*;
use crate::VulkanFrameCapture;
use octara_core::model::{
    geometry::point,
    paint::{FillRule, FontFace, FontId, Path, PathStyle, Transform},
};
use octara_render::{
    curves::CurveBuf,
    frame::{
        abi::{CLIP_ROOT, CurveDraw, CurveSpaceId, DrawPayload, GRADIENT_LINEAR, GradientParam, GradientStop, QUAD_GRADIENT, QuadDraw},
        assets::{FontInstanceKey, FrameAssets, GlyphAtlasPolicy, GlyphHintMode, GlyphKey, GlyphReservation, HintSpec, ResolutionTier},
        writer::RamFrameWriter,
    },
};

fn capture_if_mapped() -> Option<VulkanFrameCapture> {
    let context = match GpuContext::headless_frame() {
        Ok(context) => context,
        Err(VulkanError::Unsupported(_)) if std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return None,
        Err(error) => panic!("{error}"),
    };
    context.supports_mapped_frames().then(|| VulkanFrameCapture::new(context).unwrap())
}

fn rgba(r: u8, g: u8, b: u8) -> octara_render::frame::PackedColor {
    octara_render::frame::pack_color(octara_core::model::theme::Color::from_rgb8(r, g, b))
}

fn paint(writer: &mut dyn FrameWriter) {
    let identity = writer.push_transform(Transform2D::IDENTITY).unwrap();
    let translate = writer.push_transform(Transform2D { m: [1.0, 0.0, 0.0, 1.0, 2.0, 1.0], ..Transform2D::IDENTITY }).unwrap();
    let shape = writer.push_clip_shape(ClipShape { rect: [4.0, 3.0, 57.0, 44.0], radii: [6.0; 4] }).unwrap();
    let clip = writer.push_clip_node(ClipNode { parent_id: CLIP_ROOT, shape_id: shape, transform_id: translate, flags: 0 }).unwrap();

    let stop = writer
        .push_param(ParamRecord::GradientStop(GradientStop { position: 0.0, color: rgba(255, 0, 0), ..GradientStop::default() }))
        .unwrap();
    writer
        .push_param(ParamRecord::GradientStop(GradientStop { position: 1.0, color: rgba(0, 0, 255), ..GradientStop::default() }))
        .unwrap();
    let param = writer
        .push_param(ParamRecord::Gradient(GradientParam {
            geometry: [4.0, 3.0, 57.0, 3.0],
            kind: GRADIENT_LINEAR,
            first_stop: stop,
            stop_count: 2,
            ..GradientParam::default()
        }))
        .unwrap();
    writer
        .push_draw(DrawItem::new(
            [0.0, 0.0, 64.0, 48.0],
            clip,
            identity,
            [0; 2],
            DrawPayload::Quad(QuadDraw { flags: QUAD_GRADIENT, param_offset: param, ..QuadDraw::default() }),
        ))
        .unwrap();

    for x in [12.0, 39.0] {
        let path = Path::new().move_to(point(x, 10.0)).line_to(point(x + 12.0, 17.0)).line_to(point(x + 3.0, 27.0)).close();
        let mut curves = CurveBuf::default();
        let range = curves.add_path(&path, &PathStyle::Fill(FillRule::NonZero), Transform::IDENTITY).unwrap();
        let bands = writer.push_transient_curves(&curves.curves, &curves.bands, &curves.indices).unwrap();
        writer
            .push_draw(DrawItem::new(
                range.bounds,
                clip,
                translate,
                rgba(0, 255, 0),
                DrawPayload::Curve(CurveDraw {
                    curve_space_id: CurveSpaceId::TRANSIENT,
                    first_band: bands.start + range.first_band,
                    band_count: range.band_count,
                    fill_flags: range.flags,
                    curve_bounds: range.bounds,
                }),
            ))
            .unwrap();
    }
    writer.push_pass_op(PassOp::DrawSpan(0..3)).unwrap();
}

#[test]
fn mapped_vulkan_matches_staging_for_interleaved_typed_streams() {
    let Some(mut capture) = capture_if_mapped() else { return };
    let mut staged = RamFrameWriter::new([64.0, 48.0], 1.0);
    paint(&mut staged);
    let staged = staged.finish().unwrap();
    let assets = FrameAssets::default();
    let expected = capture.capture(staged.view(), &assets, 64, 48, [0.0; 4]).unwrap();
    assert_eq!(expected.pixel(18, 18), Some([0, 255, 0, 255]));

    let mut mapper = capture.mapped_writer([64.0, 48.0], 1.0).unwrap();
    paint(&mut mapper);
    let mapped = mapper.finish().unwrap();
    assert_eq!(mapped.header(), staged.view().header);
    let actual = capture.capture_mapped(mapped, &assets, 64, 48, [0.0; 4]).unwrap();
    assert_eq!(expected, actual);
}

#[test]
fn mapped_vulkan_overflow_grows_next_lease_and_rolls_back_prepared_glyph() {
    let Some(mut capture) = capture_if_mapped() else { return };
    let glyphs = GlyphAtlasPolicy::new(1, 1);
    let key = GlyphKey {
        font: FontInstanceKey {
            face: FontFace { id: FontId(1), data: (&[][..]).into(), index: 0 },
            coords: Vec::new(),
            embolden: false,
            skew: 0.0,
        },
        glyph_id: 1,
        spec: HintSpec { ppem_px: 20, subpixel_x: 0, mode: GlyphHintMode::None },
        tier: ResolutionTier::Px32,
    };
    let mut reservation = glyphs.begin().unwrap();
    assert!(matches!(reservation.reserve_glyph(key.clone()).unwrap(), GlyphReservation::Upload(_)));
    let draws = START_COUNTS[FrameStream::Draw as usize] + 1;
    let emit = |writer: &mut dyn FrameWriter| {
        let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
        for _ in 0..draws {
            writer
                .push_draw(DrawItem::new(
                    [0.0, 0.0, 16.0, 16.0],
                    CLIP_ROOT,
                    transform,
                    rgba(255, 0, 0),
                    DrawPayload::Quad(QuadDraw::default()),
                ))
                .unwrap();
        }
        writer.push_pass_op(PassOp::DrawSpan(0..draws)).unwrap();
    };
    let mut writer = capture.mapped_writer([16.0; 2], 1.0).unwrap();
    emit(&mut writer);
    assert!(matches!(writer.finish(), Err(FrameError::SizeOverflow)));
    drop(reservation);

    let mut retry = glyphs.begin().unwrap();
    assert!(matches!(retry.reserve_glyph(key).unwrap(), GlyphReservation::Upload(_)));
    let mut writer = capture.mapped_writer([16.0; 2], 1.0).unwrap();
    emit(&mut writer);
    let mapped = writer.finish().unwrap();
    let replacement = capture.mapped_writer([16.0; 2], 1.0).unwrap();
    assert!(matches!(capture.mapped_writer([16.0; 2], 1.0), Err(VulkanError::Busy)));
    drop(replacement);
    let picture = capture.capture_mapped(mapped, &FrameAssets::default(), 16, 16, [0.0; 4]).unwrap();
    assert_eq!(picture.pixel(8, 8), Some([255, 0, 0, 255]));
}
