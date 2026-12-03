use super::{GpuContext, Session, capture};
use octara_core::model::{
    geometry::Point,
    paint::{FillRule, Path, PathCmd, PathStyle, Transform},
};
use octara_render::{
    curves::CurveBuf,
    frame::{assets::FrameAssets, *},
    software::{CaptureOutcome, rasterize},
};
use std::sync::Arc;

const COLUMN: u32 = 16;
const HEIGHT: u32 = 12;

pub(super) fn compare_contrast(context: Arc<GpuContext>) {
    let mut session = Session::new(context).unwrap();
    let assets = FrameAssets::default();
    let raw = frame(0.0);
    let raw = capture(&mut session, raw.view(), &assets).unwrap();
    let enhanced = frame(1.0);
    let metal_or_vulkan = capture(&mut session, enhanced.view(), &assets).unwrap();
    let CaptureOutcome::Complete(software) = rasterize(enhanced.view(), &assets).unwrap() else {
        panic!("text fixture must have complete software coverage");
    };

    // The center scan line crosses only straight stems. The two coverage
    // samplers agree exactly there before text weight is applied.
    let y = 5;
    let mut changed = [false; 4];
    for x in 0..4 * COLUMN {
        let native = metal_or_vulkan.pixel(x, y).unwrap();
        let cpu = software.pixel(x, y).unwrap();
        assert!(native.into_iter().zip(cpu).all(|(a, b)| a.abs_diff(b) <= 1), "at {x},{y}: GPU {native:?}, CPU {cpu:?}");
        changed[x as usize / COLUMN as usize] |= raw.pixel(x, y) != Some(native);
    }
    assert_eq!(changed, [true, true, true, false]);
    for y in 0..HEIGHT {
        for x in 3 * COLUMN..4 * COLUMN {
            assert_eq!(metal_or_vulkan.pixel(x, y), raw.pixel(x, y), "vector path changed at {x},{y}");
        }
    }
}

fn frame(contrast: f32) -> RamFrame {
    let mut writer = RamFrameWriter::new([(4 * COLUMN) as f32, HEIGHT as f32], 1.0);
    writer.set_text_contrast(contrast).unwrap();
    let point = Point::new;
    let path = Path::from_commands([
        PathCmd::MoveTo(point(0.0, 0.0)),
        PathCmd::LineTo(point(2.0, 0.0)),
        PathCmd::LineTo(point(2.0, 3.0)),
        PathCmd::LineTo(point(7.5, 3.0)),
        PathCmd::LineTo(point(7.5, 9.0)),
        PathCmd::LineTo(point(8.0, 9.0)),
        PathCmd::LineTo(point(8.0, 12.0)),
        PathCmd::LineTo(point(0.0, 12.0)),
        PathCmd::Close,
    ]);
    let mut curves = CurveBuf::default();
    let range = curves.add_path(&path, &PathStyle::Fill(FillRule::NonZero), Transform::IDENTITY).unwrap();
    writer.push_transient_curves(&curves.curves, &curves.bands, &curves.indices).unwrap();
    for (i, (background, ink, text)) in [
        ([255; 4], [0, 0, 0, 255], true),
        ([0, 0, 0, 255], [255; 4], true),
        ([208, 227, 188, 255], [176, 41, 109, 168], true),
        ([255; 4], [0, 0, 0, 255], false),
    ]
    .into_iter()
    .enumerate()
    {
        let x = (i as u32 * COLUMN) as f32;
        let transform = writer.push_transform(Transform2D { m: [1.0, 0.0, 0.0, 1.0, x, 0.0], ..Transform2D::IDENTITY }).unwrap();
        writer
            .push_draw(DrawItem::new(
                [0.0, 0.0, COLUMN as f32, HEIGHT as f32],
                CLIP_ROOT,
                transform,
                packed_rgba(background),
                DrawPayload::Quad(QuadDraw::default()),
            ))
            .unwrap();
        writer
            .push_draw(DrawItem::new(
                range.bounds,
                CLIP_ROOT,
                transform,
                packed_rgba(ink),
                DrawPayload::Curve(CurveDraw {
                    curve_space_id: CurveSpaceId::TRANSIENT,
                    first_band: range.first_band,
                    band_count: range.band_count,
                    fill_flags: if text { CURVE_TEXT_STEM_DARKEN } else { 0 },
                    curve_bounds: range.bounds,
                }),
            ))
            .unwrap();
    }
    writer.push_pass_op(PassOp::DrawSpan(0..8)).unwrap();
    writer.finish().unwrap()
}

fn packed_rgba([r, g, b, a]: [u8; 4]) -> octara_render::frame::PackedColor {
    octara_render::frame::pack_color(octara_core::model::theme::Color::from_rgba8(r, g, b, a))
}
