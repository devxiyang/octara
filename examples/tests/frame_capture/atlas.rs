use octara_core::model::{
    capture::Picture,
    memory::MemoryPressure,
    paint::{FontFace, FontId},
};
use octara_render::frame::pack_half4;
use octara_render::{
    fonts::cjk,
    frame::{
        assets::{AssetResolver, DeviceAssets, FontInstanceKey, GlyphBinding, GlyphHintMode, GlyphRequest, HintSpec, PreparedFrameAssets},
        *,
    },
};

fn prepare(device: &DeviceAssets, font: &FontInstanceKey, contrast: f32) -> (RamFrame, PreparedFrameAssets) {
    let size = 24.0;
    let mut resolver = device.begin_sync().unwrap();
    let mut writer = RamFrameWriter::new([42.0, 38.0], 1.0);
    writer.set_text_contrast(contrast).unwrap();
    let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
    let glyph = resolver
        .resolve_glyph(font, GlyphRequest::pixel_aligned(351, HintSpec { ppem_px: 24, subpixel_x: 0, mode: GlyphHintMode::None }))
        .unwrap();
    let (bounds, payload) = match glyph {
        GlyphBinding::Outline(outline) => (outline.bounds, DrawPayload::Curve(outline.into())),
        GlyphBinding::Atlas { page, uv: [u0, v0, u1, v1], bounds, .. } => {
            (bounds, DrawPayload::Glyph(GlyphDraw { atlas_page: page, uv_min: [u0, v0], uv_max: [u1, v1], flags: GLYPH_STEM_DARKEN }))
        }
        _ => panic!("the fixture font has an outline"),
    };
    let [x0, y0, x1, y1] = bounds;
    writer
        .push_draw(DrawItem::new(
            [8.25 + x0 * size, 28.75 + y0 * size, 8.25 + x1 * size, 28.75 + y1 * size],
            CLIP_ROOT,
            transform,
            pack_half4([1.0, 1.0, 1.0, 1.0]),
            payload,
        ))
        .unwrap();
    writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
    let prepared = resolver.finish();
    assert!(prepared.missing.is_none());
    (writer.finish().unwrap(), prepared)
}

fn coverage(image: &Picture) -> u64 {
    image.rgba().as_chunks::<4>().0.iter().map(|pixel| u64::from(pixel[3])).sum()
}

pub(super) fn cancelled_producer_and_pressure(
    device: &DeviceAssets,
    mut capture_first: impl FnMut(FrameView<'_>, PreparedFrameAssets) -> Result<Picture, String>,
    mut capture_second: impl FnMut(FrameView<'_>, PreparedFrameAssets) -> Result<Picture, String>,
) {
    let font = FontInstanceKey {
        face: FontFace { id: FontId(117), data: cjk::REGULAR.into(), index: 0 },
        coords: Vec::new(),
        embolden: false,
        skew: 0.0,
    };

    let (_first, abandoned) = prepare(device, &font, 0.0);
    assert_eq!(abandoned.assets.glyph_uploads().len(), 1);
    let (second, fallback) = prepare(device, &font, 0.0);
    assert_eq!(second.view().streams.draws[0].kind(), Some(DrawKind::Curve));
    assert!(fallback.assets.glyph_uploads().is_empty());
    drop(abandoned);

    let analytic = capture_second(second.view(), fallback).unwrap();
    assert!(coverage(&analytic) > 10_000, "the second window must render an outline when the first frame is cancelled");

    let (rejected, pending) = prepare(device, &font, 0.0);
    let bad_view = rejected.view();
    let mut header = *bad_view.header;
    header.offsets[FrameStream::Draw as usize] = u32::MAX;
    assert!(capture_first(FrameView { header: &header, ..bad_view }, pending).is_err());

    let (cold, repaired) = prepare(device, &font, 0.0);
    assert_eq!(cold.view().streams.draws[0].kind(), Some(DrawKind::Glyph));
    assert_eq!(repaired.assets.glyph_uploads().len(), 1);
    let rasterized = capture_second(cold.view(), repaired).unwrap();
    assert!(coverage(&rasterized).abs_diff(coverage(&analytic)) < coverage(&analytic) / 4);

    let (warm, cached) = prepare(device, &font, 0.0);
    assert_eq!(warm.view().streams.draws[0].kind(), Some(DrawKind::Glyph));
    assert!(cached.assets.glyph_uploads().is_empty());
    assert_eq!(rasterized, capture_first(warm.view(), cached).unwrap());

    device.set_memory_pressure(MemoryPressure::Critical);
    assert!(device.resident_pages().is_empty());
    let (evicted, fallback) = prepare(device, &font, 0.0);
    assert_eq!(evicted.view().streams.draws[0].kind(), Some(DrawKind::Curve));
    assert_eq!(analytic, capture_second(evicted.view(), fallback).unwrap());
    device.set_memory_pressure(MemoryPressure::Normal);
    let (restored, cold) = prepare(device, &font, 0.0);
    assert_eq!(cold.assets.glyph_uploads().len(), 1);
    assert_eq!(rasterized, capture_first(restored.view(), cold).unwrap());

    let (stale, old_device) = prepare(device, &font, 0.0);
    device.replace_device(device.device_generation() + 1);
    assert!(capture_first(stale.view(), old_device).is_err());
    let (new_frame, new_device) = prepare(device, &font, 0.0);
    assert_eq!(new_device.assets.glyph_uploads().len(), 1);
    assert_eq!(rasterized, capture_first(new_frame.view(), new_device).unwrap());
}

pub(super) fn contrast(context: std::sync::Arc<super::GpuContext>) {
    use octara_render::software::{CaptureOutcome, rasterize};

    let policy = context.frame_assets(1);
    let mut session = super::Session::new(context).unwrap();
    let font = FontInstanceKey {
        face: FontFace { id: FontId(118), data: cjk::REGULAR.into(), index: 0 },
        coords: Vec::new(),
        embolden: false,
        skew: 0.0,
    };
    let mut capture = |contrast| {
        let (frame, prepared) = prepare(&policy, &font, contrast);
        assert_eq!(frame.view().streams.draws[0].kind(), Some(DrawKind::Glyph));
        let CaptureOutcome::Complete(software) = rasterize(frame.view(), &prepared.assets).unwrap() else {
            panic!("atlas glyphs are supported by software");
        };
        let native = super::capture_prepared(&mut session, frame.view(), prepared).unwrap();
        [native, software]
    };
    let raw = capture(0.0);
    let corrected = capture(1.0);
    for (raw, corrected) in raw.into_iter().zip(corrected) {
        let mut changed = false;
        for (before, after) in raw.rgba().as_chunks::<4>().0.iter().zip(corrected.rgba().as_chunks::<4>().0) {
            let coverage = f32::from(before[3]) / 255.0;
            let expected = (255.0 * coverage / (1.0 + 0.65 * (1.0 - coverage))).round() as u8;
            assert!(expected.abs_diff(after[3]) <= 1, "coverage {coverage}: expected {expected}, got {}", after[3]);
            changed |= before[3] != after[3];
        }
        assert!(changed);
    }
}

pub(super) fn cpu_masks_upload_once(context: std::sync::Arc<super::GpuContext>) {
    use octara_render::software::{CaptureOutcome, rasterize};

    let font = FontInstanceKey {
        face: FontFace { id: FontId(122), data: cjk::REGULAR.into(), index: 0 },
        coords: Vec::new(),
        embolden: false,
        skew: 0.0,
    };
    let assets = context.frame_assets(1);
    let mut session = super::Session::new(context).unwrap();
    let mut capture = |cold: bool| {
        let mut resolver = assets.begin_sync().unwrap();
        let request = GlyphRequest {
            glyph_id: 351,
            physical_size: 14.0,
            resident_phase_position: None,
            pixel: Some(HintSpec { ppem_px: 14, subpixel_x: 0, mode: GlyphHintMode::SmoothLight }),
            foreground: [0, 0, 0, 255],
        };
        let GlyphBinding::Atlas { page, uv, pixel, .. } = resolver.resolve_glyph(&font, request).unwrap() else {
            panic!("expected a CPU-rasterized glyph mask");
        };
        let prepared = resolver.finish();
        assert_eq!(prepared.assets.glyph_uploads().len(), usize::from(cold));
        assert_eq!(prepared.assets.curves().count(), 0);
        let mut writer = RamFrameWriter::new([32.0, 32.0], 1.0);
        let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
        writer
            .push_draw(DrawItem::new(
                [6.0, 6.0, 6.0 + pixel.size[0] as f32, 6.0 + pixel.size[1] as f32],
                CLIP_ROOT,
                transform,
                pack_half4([1.0, 1.0, 1.0, 1.0]),
                DrawPayload::Glyph(GlyphDraw { atlas_page: page, uv_min: [uv[0], uv[1]], uv_max: [uv[2], uv[3]], flags: 0 }),
            ))
            .unwrap();
        writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
        let frame = writer.finish().unwrap();
        let CaptureOutcome::Complete(cpu) = rasterize(frame.view(), &prepared.assets).unwrap() else {
            panic!("software must consume the same byte mask");
        };
        let gpu = super::capture_prepared(&mut session, frame.view(), prepared).unwrap();
        assert!(coverage(&gpu) > 1000);
        // Alpha is the R8 mask under opaque ink on a transparent background.
        // Straight RGB goes through unpremultiplication after GPU quantization.
        assert!(gpu.rgba()[3..].iter().step_by(4).eq(cpu.rgba()[3..].iter().step_by(4)));
        gpu
    };
    assert_eq!(capture(true), capture(false));
}
