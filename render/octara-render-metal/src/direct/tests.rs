use super::*;
use octara_core::model::{
    memory::MemoryPressure,
    paint::{FontFace, FontId},
};
use octara_render::frame::{
    CLIP_ROOT, DrawItem, DrawPayload, FrameWriter, GlyphDraw, PassOp, RamFrame, RamFrameWriter, Transform2D,
    assets::{AssetResolver, FontInstanceKey, GlyphBinding},
};
use skrifa::MetadataProvider;

fn prepare_glyph(policy: &DeviceAssets) -> (RamFrame, PreparedFrameAssets) {
    let bytes = octara_render::fonts::cjk::REGULAR;
    let glyph = skrifa::FontRef::from_index(bytes, 0).unwrap().charmap().map('\u{4e2d}').unwrap().to_u32();
    let font = FontInstanceKey {
        face: FontFace { id: FontId(932), data: bytes.into(), index: 0 },
        coords: Vec::new(),
        embolden: false,
        skew: 0.0,
    };
    let mut resolver = policy.begin_sync().unwrap();
    let GlyphBinding::Atlas { page, uv, outline_ref, raster_job: Some(job), .. } = resolver.resolve_glyph(&font, glyph, 25.0).unwrap()
    else {
        panic!("expected a new raster reservation");
    };
    let mut writer = RamFrameWriter::new([32.0; 2], 1.0);
    writer.push_transform(Transform2D::IDENTITY).unwrap();
    writer.push_raster_job(job).unwrap();
    writer
        .push_draw(DrawItem::new(
            [0.0, 0.0, 32.0, 32.0],
            CLIP_ROOT,
            0,
            u32::MAX,
            DrawPayload::Glyph(GlyphDraw { atlas_page: page, uv_min: [uv[0], uv[1]], uv_max: [uv[2], uv[3]], outline_ref, flags: 0 }),
        ))
        .unwrap();
    writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
    (writer.finish().unwrap(), resolver.finish())
}

#[test]
fn metal_retirement_failure_releases_scheduled_glyphs_and_critical_pages() {
    objc2::rc::autoreleasepool(|_| {
        let context = match GpuContext::system_default_frame() {
            Ok(context) => context,
            Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return,
            Err(error) => panic!("{error}"),
        };
        let policy = context.frame_assets(1);
        let mut session = MetalFrameSession::new(context.clone()).unwrap();
        let (frame, prepared) = prepare_glyph(&policy);
        let offscreen = Offscreen::new(context.device(), 32, 32).unwrap();
        session.record(&offscreen.target, frame.view(), &prepared.assets, [0.0; 4], Some(offscreen.residency.set()), None).unwrap();
        context.set_glyph_memory_pressure(MemoryPressure::Critical);
        assert_eq!(policy.resident_pages().len(), 1);
        assert!(context.glyph_atlas_bytes() >= 4 * 1024 * 1024);

        let (send, receive) = std::sync::mpsc::sync_channel(1);
        session.fail_next_gpu_retirement.set(true);
        session
            .submit(None, false, Some((prepared.reservation, policy.clone())), move |result| {
                let _ = send.send(result.map_err(|failure| failure.error));
            })
            .unwrap();
        session.wait_for_frame().unwrap();
        assert_eq!(receive.recv_timeout(Duration::from_secs(5)).unwrap().unwrap_err(), "injected Metal retirement failure");
        assert!(policy.resident_pages().is_empty());
        assert_eq!(context.glyph_atlas_bytes(), 0);

        context.set_glyph_memory_pressure(MemoryPressure::Normal);
        let (retry, prepared) = prepare_glyph(&policy);
        let image = session.capture_prepared(retry.view(), prepared).unwrap();
        assert!((0..32).any(|x| (0..32).any(|y| image.pixel(x, y).unwrap()[3] > 128)));
    });
}
