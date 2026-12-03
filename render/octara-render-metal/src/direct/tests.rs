use super::*;
use octara_core::model::{
    memory::MemoryPressure,
    paint::{FontFace, FontId},
};
use octara_render::frame::pack_half4;
use octara_render::frame::{
    CLIP_ROOT, DrawItem, DrawPayload, FrameWriter, GlyphDraw, PassOp, RamFrame, RamFrameWriter, Transform2D,
    assets::{AssetResolver, FontInstanceKey, GlyphBinding, GlyphHintMode, GlyphRequest, HintSpec, PreparedFrameAssets},
};
use skrifa::MetadataProvider;
use std::sync::Mutex;

static DIRECT_TEST_DEVICE: Mutex<()> = Mutex::new(());

fn prepare_glyph(policy: &DeviceAssets, id: FontId) -> (RamFrame, PreparedFrameAssets) {
    let bytes = octara_render::fonts::cjk::REGULAR;
    let glyph = skrifa::FontRef::from_index(bytes, 0).unwrap().charmap().map('\u{4e2d}').unwrap().to_u32();
    let font = FontInstanceKey { face: FontFace { id, data: bytes.into(), index: 0 }, coords: Vec::new(), embolden: false, skew: 0.0 };
    let mut resolver = policy.begin_sync().unwrap();
    let GlyphBinding::Atlas { page, uv, .. } = resolver
        .resolve_glyph(&font, GlyphRequest::pixel_aligned(glyph, HintSpec { ppem_px: 25, subpixel_x: 0, mode: GlyphHintMode::None }))
        .unwrap()
    else {
        panic!("expected a new raster reservation");
    };
    let mut writer = RamFrameWriter::new([32.0; 2], 1.0);
    writer.push_transform(Transform2D::IDENTITY).unwrap();
    writer
        .push_draw(DrawItem::new(
            [0.0, 0.0, 32.0, 32.0],
            CLIP_ROOT,
            0,
            pack_half4([1.0, 1.0, 1.0, 1.0]),
            DrawPayload::Glyph(GlyphDraw { atlas_page: page, uv_min: [uv[0], uv[1]], uv_max: [uv[2], uv[3]], flags: 0 }),
        ))
        .unwrap();
    writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
    let prepared = resolver.finish();
    assert_eq!(prepared.assets.glyph_uploads().len(), 1);
    (writer.finish().unwrap(), prepared)
}

#[test]
fn metal_retirement_failure_releases_scheduled_glyphs_and_critical_pages() {
    let _serialized = DIRECT_TEST_DEVICE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    objc2::rc::autoreleasepool(|_| {
        let context = match GpuContext::system_default_frame() {
            Ok(context) => context,
            Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return,
            Err(error) => panic!("{error}"),
        };
        let policy = context.frame_assets(1);
        let mut session = MetalFrameSession::new(context.clone()).unwrap();
        let (frame, prepared) = prepare_glyph(&policy, FontId(932));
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
        let (retry, prepared) = prepare_glyph(&policy, FontId(932));
        let image = session.capture_prepared(retry.view(), prepared).unwrap();
        assert!((0..32).any(|x| (0..32).any(|y| image.pixel(x, y).unwrap()[3] > 128)));
    });
}

#[test]
fn mapped_slots_overlap_preparation_and_retire_across_pressure_epochs() {
    let _serialized = DIRECT_TEST_DEVICE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    objc2::rc::autoreleasepool(|_| {
        let context = match GpuContext::system_default_frame() {
            Ok(context) => context,
            Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return,
            Err(error) => panic!("{error}"),
        };
        let mut session = MetalFrameSession::new(context.clone()).unwrap();
        let writer = session.mapped_writer([4.0; 2], 1.0).unwrap();
        let old = writer.finish().unwrap();
        let address = old.streams().addresses[FrameStream::Draw as usize];
        let target = Offscreen::new(context.device(), 4, 4).unwrap();
        session
            .record_frame(&target.target, FrameInput::Mapped(old), &FrameAssets::default(), [0.0; 4], Some(target.residency.set()), None)
            .unwrap();
        session.submit(None, false, None, |_| {}).unwrap();
        let mut second = session.mapped_writer([4.0; 2], 1.0).unwrap();
        second.push_transform(Transform2D::IDENTITY).unwrap();
        assert!(session.mapped_writer([4.0; 2], 1.0).is_err());
        let second = second.finish().unwrap();
        assert_ne!(second.streams().addresses[FrameStream::Draw as usize], address);
        session.set_pressure(true);
        if session.pending.is_some() {
            session.wait_for_frame().unwrap();
        }

        let fresh = session.mapped_writer([4.0; 2], 1.0).unwrap().finish().unwrap();
        assert_ne!(fresh.streams().addresses[FrameStream::Draw as usize], second.streams().addresses[FrameStream::Draw as usize]);
        drop(second);
        drop(fresh);
        session.set_pressure(false);
        let frame = session.mapped_writer([4.0; 2], 1.0).unwrap().finish().unwrap();
        assert_eq!(session.capture_mapped(frame, &FrameAssets::default()).unwrap().pixel(1, 1), Some([0; 4]));
    });
}

#[test]
fn mapped_overflow_rolls_back_cold_glyph_reservations_before_replay() {
    let _serialized = DIRECT_TEST_DEVICE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    objc2::rc::autoreleasepool(|_| {
        let context = match GpuContext::system_default_frame() {
            Ok(context) => context,
            Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return,
            Err(error) => panic!("{error}"),
        };
        let policy = context.frame_assets(1);
        let mut session = MetalFrameSession::new(context).unwrap();
        let emit = |writer: &mut MappedMetalFrameWriter, view: FrameView<'_>| {
            writer.push_transform(view.streams.transforms[0]).unwrap();
            for _ in 0..300 {
                writer.push_draw(view.streams.draws[0]).unwrap();
            }
            writer.push_pass_op(PassOp::DrawSpan(0..300)).unwrap();
        };

        let (ram, aborted) = prepare_glyph(&policy, FontId(933));
        let mut overflow = session.mapped_writer([32.0; 2], 1.0).unwrap();
        emit(&mut overflow, ram.view());
        assert!(matches!(overflow.finish(), Err(octara_render::frame::FrameError::SizeOverflow)));
        drop(aborted);

        let (ram, fresh) = prepare_glyph(&policy, FontId(933));
        let mut replay = session.mapped_writer([32.0; 2], 1.0).unwrap();
        emit(&mut replay, ram.view());
        let frame = replay.finish().unwrap();
        let rendered = session.capture_mapped_prepared(frame, fresh).unwrap();
        assert_eq!(session.last_recorded_stats().unwrap().glyph_upload_passes, 1);
        assert!((0..32).any(|x| (0..32).any(|y| rendered.pixel(x, y).unwrap()[3] > 128)));
    });
}
