use octara_core::model::{
    capture::Picture,
    memory::MemoryPressure,
    paint::{FontFace, FontId},
};
use octara_render::{
    fonts::cjk,
    frame::{
        assets::{AssetResolver, DeviceAssets, FontInstanceKey, GlyphBinding, PreparedFrameAssets},
        *,
    },
};

fn prepare(device: &DeviceAssets, font: &FontInstanceKey) -> (RamFrame, PreparedFrameAssets) {
    let size = 24.0;
    let mut resolver = device.begin_sync().unwrap();
    let mut writer = RamFrameWriter::new([42.0, 38.0], 1.0);
    let transform = writer.push_transform(Transform2D::IDENTITY).unwrap();
    let glyph = resolver.resolve_glyph(font, 351, size).unwrap();
    let (bounds, payload) = match glyph {
        GlyphBinding::Outline(outline) => (outline.bounds, DrawPayload::Curve(outline.into())),
        GlyphBinding::Atlas { page, uv: [u0, v0, u1, v1], bounds, outline_ref, raster_job } => {
            if let Some(job) = raster_job {
                writer.push_raster_job(job).unwrap();
            }
            (bounds, DrawPayload::Glyph(GlyphDraw { atlas_page: page, uv_min: [u0, v0], uv_max: [u1, v1], outline_ref, flags: 0 }))
        }
        _ => panic!("the fixture font has an outline"),
    };
    let [x0, y0, x1, y1] = bounds;
    writer
        .push_draw(DrawItem::new(
            [8.25 + x0 * size, 28.75 + y0 * size, 8.25 + x1 * size, 28.75 + y1 * size],
            CLIP_ROOT,
            transform,
            u32::MAX,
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

    let (first, abandoned) = prepare(device, &font);
    assert_eq!(first.view().streams.raster_jobs.len(), 1);
    let (second, fallback) = prepare(device, &font);
    assert_eq!(second.view().streams.draws[0].kind(), Some(DrawKind::Curve));
    assert!(second.view().streams.raster_jobs.is_empty());
    drop(abandoned);

    let analytic = capture_second(second.view(), fallback).unwrap();
    assert!(coverage(&analytic) > 10_000, "the second window must render an outline when the first frame is cancelled");

    let (rejected, pending) = prepare(device, &font);
    let bad_view = rejected.view();
    let mut header = *bad_view.header;
    header.offsets[FrameStream::Draw as usize] = u32::MAX;
    assert!(capture_first(FrameView { header: &header, ..bad_view }, pending).is_err());

    let (cold, repaired) = prepare(device, &font);
    assert_eq!(cold.view().streams.draws[0].kind(), Some(DrawKind::Glyph));
    assert_eq!(cold.view().streams.raster_jobs.len(), 1);
    let rasterized = capture_second(cold.view(), repaired).unwrap();
    assert!(coverage(&rasterized).abs_diff(coverage(&analytic)) < coverage(&analytic) / 4);

    let (warm, cached) = prepare(device, &font);
    assert_eq!(warm.view().streams.draws[0].kind(), Some(DrawKind::Glyph));
    assert!(warm.view().streams.raster_jobs.is_empty());
    assert_eq!(rasterized, capture_first(warm.view(), cached).unwrap());

    device.set_memory_pressure(MemoryPressure::Critical);
    assert!(device.resident_pages().is_empty());
    let (evicted, fallback) = prepare(device, &font);
    assert_eq!(evicted.view().streams.draws[0].kind(), Some(DrawKind::Curve));
    assert_eq!(analytic, capture_second(evicted.view(), fallback).unwrap());
    device.set_memory_pressure(MemoryPressure::Normal);
    let (restored, cold) = prepare(device, &font);
    assert_eq!(restored.view().streams.raster_jobs.len(), 1);
    assert_eq!(rasterized, capture_first(restored.view(), cold).unwrap());

    let (stale, old_device) = prepare(device, &font);
    device.replace_device(device.device_generation() + 1);
    assert!(capture_first(stale.view(), old_device).is_err());
    let (new_frame, new_device) = prepare(device, &font);
    assert_eq!(new_frame.view().streams.raster_jobs.len(), 1);
    assert_eq!(rasterized, capture_first(new_frame.view(), new_device).unwrap());
}
