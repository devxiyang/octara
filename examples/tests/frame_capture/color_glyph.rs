#[path = "../../../render/octara-render/tests/fixtures/colr.rs"]
mod fixtures;

use super::{GpuContext, Session, capture};
use octara_core::model::paint::{FontFace, FontId};
use octara_render::frame::pack_half4;
use octara_render::{
    frame::{
        assets::{AssetResolver, CpuAssetResolver, FontInstanceKey, GlyphBinding, GlyphRequest, ImageBindingSource},
        *,
    },
    software::{CaptureOutcome, rasterize},
};
use std::sync::Arc;

pub(super) fn same_pixels(context: Arc<GpuContext>) {
    let mut session = Session::new(context).unwrap();
    for bytes in [fixtures::v0(), fixtures::v1(4, 0), fixtures::composite(13)] {
        let font = FontInstanceKey {
            face: FontFace { id: FontId(555), data: Arc::<[u8]>::from(bytes).into(), index: 0 },
            coords: Vec::new(),
            embolden: false,
            skew: 0.0,
        };
        let mut resolver = CpuAssetResolver::default();
        let request = GlyphRequest { foreground: [48, 168, 240, 255], ..GlyphRequest::new(u32::from(fixtures::BASE), 44.0) };
        let GlyphBinding::Image { texture_slot, color_glyph: true, .. } = resolver.resolve_glyph(&font, request).unwrap() else {
            panic!("COLR must emit a straight RGBA image");
        };
        let assets = resolver.finish();
        let Some(ImageBindingSource::Pixels(image)) = assets.image(texture_slot) else { panic!("missing COLR image") };
        let (w, h) = (image.frame().width as f32, image.frame().height as f32);
        let mut writer = RamFrameWriter::new([132.0, 132.0], 1.0);
        let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
        writer
            .push_draw(DrawItem::new(
                [0.0, 0.0, 132.0, 132.0],
                CLIP_ROOT,
                transform,
                pack_color(octara_core::model::theme::rgb(0x101820)),
                DrawPayload::Quad(QuadDraw::default()),
            ))
            .unwrap();
        writer
            .push_draw(DrawItem::new(
                [2.0, 2.0, w + 2.0, h + 2.0],
                CLIP_ROOT,
                transform,
                pack_half4([1.0, 1.0, 1.0, 1.0]),
                DrawPayload::Image(ImageDraw {
                    texture_slot,
                    uv_min: [0.0; 2],
                    uv_max: [1.0; 2],
                    sampler_flags: IMAGE_COLOR_GLYPH,
                    ..ImageDraw::default()
                }),
            ))
            .unwrap();
        writer.push_pass_op(PassOp::DrawSpan(0..2)).unwrap();
        let frame = writer.finish().unwrap();
        let native = capture(&mut session, frame.view(), &assets).unwrap();
        let CaptureOutcome::Complete(software) = rasterize(frame.view(), &assets).unwrap() else {
            panic!("software must fully render COLR images");
        };
        let delta = native.rgba().iter().zip(software.rgba()).map(|(&a, &b)| a.abs_diff(b)).max().unwrap();
        assert!(delta <= 1, "COLR capture difference was {delta} channels");
        assert!(native.rgba().as_chunks::<4>().0.iter().any(|pixel| pixel[0] > 80 || pixel[2] > 80));
    }
    // Kept by the shared fixture module for the separate CPU recursion-limit test.
    let _ = fixtures::deep_v1 as fn() -> Vec<u8>;
}
