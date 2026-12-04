use octara_core::model::{
    geometry::point,
    image::{ExternalTextureHandle, ExternalTextureKind, Image},
    memory::MemoryPressure,
    paint::{FillRule, FontFace, FontId, Path, PathStyle, Transform},
};
use octara_render::frame::assets::{GlyphHintMode, GlyphRequest, HintSpec};
use octara_render::{
    curves::CurveBuf,
    frame::assets::{
        AssetError, AssetResolver, CpuAssetResolver, CurveChunk, CurveStore, DeviceAssets, FontInstanceKey, GlyphAtlasPolicy, GlyphBinding,
        GpuCompletionToken, ImageBindingSource,
    },
};
use std::sync::Arc;

const CJK: &[u8] = include_bytes!("../fonts/NotoSansSC-Regular-subset.ttf");
const CJK_GLYPH: u32 = 351;

fn mask_request(glyph: u32, ppem_px: u16) -> GlyphRequest {
    GlyphRequest::pixel_aligned(glyph, HintSpec { ppem_px, subpixel_x: 0, mode: GlyphHintMode::None })
}

fn font(data: impl Into<octara_core::model::paint::FontData>) -> FontInstanceKey {
    FontInstanceKey { face: FontFace { id: FontId(1), data: data.into(), index: 0 }, coords: Vec::new(), embolden: false, skew: 0.0 }
}

#[test]
fn a_cold_outline_can_finish_before_a_window_registers_its_wake() {
    let device = DeviceAssets::new(1, 2);
    let font = font(CJK);
    let mut first = device.begin().unwrap();
    assert_eq!(first.resolve_glyph(&font, mask_request(CJK_GLYPH, 20)).unwrap(), GlyphBinding::Missing);
    let mut second = device.begin().unwrap();
    assert_eq!(second.resolve_glyph(&font, mask_request(CJK_GLYPH, 20)).unwrap(), GlyphBinding::Missing);
    let a = first.finish().missing.unwrap();
    let b = second.finish().missing.unwrap();
    assert!(!device.outlines_ready(&a));
    let unrelated = DeviceAssets::new(1, 2);
    assert_eq!(unrelated.install_outlines(a.prepare()), Err(AssetError::StaleDevice));
    assert!(!unrelated.outlines_ready(&a));

    let late = b.prepare();
    device.install_outlines(a.prepare()).unwrap();
    assert!(device.outlines_ready(&a));
    assert!(device.outlines_ready(&b));
    assert!(matches!(device.begin().unwrap().resolve_glyph(&font, mask_request(CJK_GLYPH, 20)).unwrap(), GlyphBinding::Atlas { .. }));

    device.replace_device(2);
    assert!(!device.outlines_ready(&b));
    assert_eq!(device.install_outlines(late), Err(AssetError::StaleDevice));
    assert!(matches!(device.begin().unwrap().resolve_glyph(&font, mask_request(CJK_GLYPH, 20)).unwrap(), GlyphBinding::Atlas { .. }));
}

#[test]
fn binding_ownership_distinguishes_devices_and_batches_even_when_ids_match() {
    let device = DeviceAssets::new(1, 1);
    let unrelated = DeviceAssets::new(1, 1);
    let first = device.begin().unwrap().finish();
    let second = device.begin().unwrap().finish();
    assert!(device.owns(&first.reservation));
    assert!(device.owns_frame(&first.assets));
    assert!(first.reservation.owns_assets(&first.assets.clone()));
    assert!(!first.reservation.owns_assets(&second.assets));
    assert!(!unrelated.owns(&first.reservation));
    assert!(!unrelated.owns_frame(&first.assets));
    device.replace_device(2);
    assert!(!device.owns(&first.reservation));
    assert!(!device.owns_frame(&first.assets));
}

#[test]
fn reservations_upload_once_and_fall_back_until_a_producer_succeeds() {
    let device = DeviceAssets::new(3, 1);
    let font = font(CJK);
    let mut producer = device.begin_sync().unwrap();
    let GlyphBinding::Atlas { uv, pixel, .. } = producer.resolve_glyph(&font, mask_request(CJK_GLYPH, 20)).unwrap() else {
        panic!("cold atlas tile must schedule a job");
    };
    let page = GlyphAtlasPolicy::page_size() as f32;
    assert_eq!(uv, [1, 1, 1 + pixel.size[0], 1 + pixel.size[1]].map(|texel| texel as f32 / page));
    assert!(matches!(producer.resolve_glyph(&font, mask_request(CJK_GLYPH, 20)).unwrap(), GlyphBinding::Atlas { .. }));
    let mut competing = device.begin_sync().unwrap();
    assert!(matches!(competing.resolve_glyph(&font, mask_request(CJK_GLYPH, 20)).unwrap(), GlyphBinding::Outline(_)));
    let pending = producer.finish();
    assert_eq!(pending.assets.glyph_uploads().len(), 1);
    assert_eq!(pending.assets.glyph_uploads()[0].rect_px, [0, 0, pixel.size[0] + 2, pixel.size[1] + 2]);
    pending.reservation.rollback();

    let mut replacement = device.begin_sync().unwrap();
    assert!(matches!(replacement.resolve_glyph(&font, mask_request(CJK_GLYPH, 20)).unwrap(), GlyphBinding::Atlas { .. }));
    let bad = GpuCompletionToken { device_gen: 3, submission: 1 };
    device.complete(bad, false);
    let replacement = replacement.finish();
    assert_eq!(replacement.assets.glyph_uploads().len(), 1);
    replacement.reservation.commit(bad).unwrap();

    let mut retry = device.begin_sync().unwrap();
    assert!(matches!(retry.resolve_glyph(&font, mask_request(CJK_GLYPH, 20)).unwrap(), GlyphBinding::Atlas { .. }));
    let success = GpuCompletionToken { device_gen: 3, submission: 2 };
    let retry = retry.finish();
    assert_eq!(retry.assets.glyph_uploads().len(), 1);
    retry.reservation.commit(success).unwrap();
    device.complete(success, true);
    let mut warm = device.begin_sync().unwrap();
    assert!(matches!(warm.resolve_glyph(&font, mask_request(CJK_GLYPH, 20)).unwrap(), GlyphBinding::Atlas { .. }));
    let warm = warm.finish();
    assert!(warm.assets.glyph_uploads().is_empty());
    assert_eq!(warm.assets.atlas_pages().collect::<Vec<_>>(), [0]);
}

#[test]
fn a_later_completion_cannot_publish_an_earlier_failed_atlas_tile() {
    let device = DeviceAssets::new(1, 1);
    let font = font(CJK);
    let first = GpuCompletionToken { device_gen: 1, submission: 1 };
    let second = GpuCompletionToken { device_gen: 1, submission: 2 };
    for (glyph, token) in [(CJK_GLYPH, first), (CJK_GLYPH + 1, second)] {
        let mut producer = device.begin_sync().unwrap();
        assert!(matches!(producer.resolve_glyph(&font, mask_request(glyph, 20)).unwrap(), GlyphBinding::Atlas { .. }));
        let pending = producer.finish();
        assert_eq!(pending.assets.glyph_uploads().len(), 1);
        pending.reservation.commit(token).unwrap();
    }

    device.complete(second, true);
    let mut observer = device.begin_sync().unwrap();
    assert!(matches!(observer.resolve_glyph(&font, mask_request(CJK_GLYPH, 20)).unwrap(), GlyphBinding::Outline(_)));
    assert!(matches!(observer.resolve_glyph(&font, mask_request(CJK_GLYPH + 1, 20)).unwrap(), GlyphBinding::Atlas { .. }));

    assert!(observer.finish().assets.glyph_uploads().is_empty());
    device.complete(first, false);
    let mut retry = device.begin_sync().unwrap();
    assert!(matches!(retry.resolve_glyph(&font, mask_request(CJK_GLYPH, 20)).unwrap(), GlyphBinding::Atlas { .. }));
    assert_eq!(retry.finish().assets.glyph_uploads().len(), 1);
}

#[test]
fn critical_pressure_stops_admitting_atlas_readers_while_the_last_submission_retires() {
    let device = DeviceAssets::new(1, 1);
    let font = font(CJK);
    let mut producer = device.begin_sync().unwrap();
    producer.resolve_glyph(&font, mask_request(CJK_GLYPH, 18)).unwrap();
    let token = GpuCompletionToken { device_gen: 1, submission: 1 };
    producer.finish().reservation.commit(token).unwrap();
    device.complete(token, true);

    let mut reader = device.begin_sync().unwrap();
    assert!(matches!(reader.resolve_glyph(&font, mask_request(CJK_GLYPH, 18)).unwrap(), GlyphBinding::Atlas { .. }));
    let token = GpuCompletionToken { device_gen: 1, submission: 2 };
    reader.finish().reservation.commit(token).unwrap();
    device.set_memory_pressure(MemoryPressure::Critical);
    assert_eq!(device.resident_pages(), [0]);
    let mut next = device.begin_sync().unwrap();
    assert!(matches!(next.resolve_glyph(&font, mask_request(CJK_GLYPH, 18)).unwrap(), GlyphBinding::Outline(_)));
    device.complete(token, true);
    assert!(device.resident_pages().is_empty());
}

#[test]
fn submitted_frames_own_curve_and_external_leases_until_gpu_completion() {
    let device = DeviceAssets::new(1, 0);
    let path = Path::new().move_to(point(0.0, 0.0)).line_to(point(2.0, 0.0)).line_to(point(2.0, 2.0)).close();
    let mut curves = CurveBuf::default();
    let range = curves.add_path(&path, &PathStyle::Fill(FillRule::NonZero), Transform::IDENTITY).unwrap();
    let chunk = Arc::new(CurveChunk { curves, range });
    let weak_curve = Arc::downgrade(&chunk);
    let texture = ExternalTextureHandle::new(ExternalTextureKind::Vulkan, (2, 2), ());
    let weak_texture = texture.downgrade();
    let mut resolver = device.begin().unwrap();
    let binding = resolver.resolve_curve(chunk).unwrap();
    let slot = resolver.resolve_image(&ImageBindingSource::External(texture)).unwrap().unwrap();
    let frame = resolver.finish();
    assert_eq!(frame.assets.curves().count(), 1);
    assert_eq!(frame.assets.device_generation(), Some(1));
    let consumer = frame.assets.external_consumer(slot).unwrap();
    let token = GpuCompletionToken { device_gen: 1, submission: 1 };
    frame.reservation.commit(token).unwrap();
    drop(frame.assets);
    assert_eq!(device.resident_curves(), [binding.space_id]);
    assert!(weak_curve.upgrade().is_some());

    device.complete(token, false);
    assert!(device.resident_curves().is_empty());
    assert!(weak_curve.upgrade().is_none());
    assert!(weak_texture.upgrade().is_some());
    drop(consumer);
    assert!(weak_texture.upgrade().is_none());
}

#[test]
fn malformed_curve_data_does_not_consume_a_persistent_space() {
    let path = Path::new().move_to(point(0.0, 0.0)).line_to(point(2.0, 0.0)).line_to(point(2.0, 2.0)).close();
    let mut curves = CurveBuf::default();
    let range = curves.add_path(&path, &PathStyle::Fill(FillRule::NonZero), Transform::IDENTITY).unwrap();
    let mut store = CurveStore::new(1);
    let first_index = curves.indices[0];
    curves.indices[0] = u32::MAX;
    let mut chunk = Arc::new(CurveChunk { curves, range });
    assert!(matches!(store.bind(&chunk), Err(AssetError::InvalidCurve(_))));
    Arc::get_mut(&mut chunk).unwrap().curves.indices[0] = first_index;
    assert_eq!(store.bind(&chunk).unwrap().space_id.0, 1);
}

#[test]
fn the_texture_table_keeps_distinct_pixel_snapshots_of_a_live_image() {
    let image = Image::rgba(1, 1, [5, 20, 35, 255]);
    let past = ImageBindingSource::Pixels(image.sample());
    image.set(1, 1, [25, 40, 55, 255]);
    let present = ImageBindingSource::Pixels(image.sample());
    let mut cpu = CpuAssetResolver::default();
    assert_eq!(cpu.resolve_image(&past).unwrap(), Some(0));
    assert_eq!(cpu.resolve_image(&present).unwrap(), Some(1));
    assert_eq!(cpu.resolve_image(&past).unwrap(), Some(0));
    assert_eq!(cpu.finish().images().collect::<Vec<_>>(), [(0, &past), (1, &present)]);
}

#[test]
fn an_external_rgba_fallback_is_validated_and_retains_its_consumer() {
    let sample = Image::rgba(1, 1, [50, 60, 70, 255]).sample();
    let texture = ExternalTextureHandle::new(ExternalTextureKind::Vulkan, (1, 1), sample.clone());
    let wrong_size = ExternalTextureHandle::new(ExternalTextureKind::Vulkan, (2, 1), sample.clone());
    assert!(ImageBindingSource::External(wrong_size).pixel_fallback().is_none());

    let device = DeviceAssets::new(1, 1);
    let mut frame = device.begin().unwrap();
    let slot = frame.resolve_image(&ImageBindingSource::External(texture.clone())).unwrap().unwrap();
    let frame = frame.finish();
    assert_eq!(frame.assets.image(slot).unwrap().pixel_fallback(), Some(&sample));
    assert_eq!(frame.assets.external_consumer(slot).unwrap().texture(), &texture);
}

#[test]
fn an_embedded_bitmap_glyph_binds_an_image_and_never_allocates_atlas_texels() {
    let font = font(bitmap_font());
    let device = DeviceAssets::new(1, 1);
    let mut resolver = device.begin_sync().unwrap();
    let GlyphBinding::Image { texture_slot, bounds, .. } = resolver.resolve_glyph(&font, GlyphRequest::new(1, 18.0)).unwrap() else {
        panic!("the embedded glyph must resolve to an image");
    };
    assert!(bounds[0] < bounds[2] && bounds[1] < bounds[3]);
    let frame = resolver.finish();
    let Some(ImageBindingSource::Pixels(sample)) = frame.assets.image(texture_slot) else { panic!("bitmap pixels are required") };
    assert_eq!(sample.frame().rgba.as_ref(), &[230, 75, 30, 255].repeat(4));
    assert!(frame.assets.atlas_pages().next().is_none());
    assert!(device.resident_pages().is_empty());
}

fn bitmap_font() -> Arc<[u8]> {
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, 2, 2);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header().unwrap().write_image_data(&[230, 75, 30, 255].repeat(4)).unwrap();
    }

    let mut head = [0_u8; 54];
    head[..4].copy_from_slice(&0x10000_u32.to_be_bytes());
    head[12..16].copy_from_slice(&0x5f0f3cf5_u32.to_be_bytes());
    head[18..20].copy_from_slice(&1000_u16.to_be_bytes());
    let maxp = [0, 0, 0x50, 0, 0, 2];
    let mut sbix = vec![0, 1, 0, 1, 0, 0, 0, 1, 0, 0, 0, 12, 0, 16, 0, 72];
    for offset in [16, 16, 24 + png.len() as u32] {
        sbix.extend_from_slice(&offset.to_be_bytes());
    }
    sbix.extend_from_slice(&[0; 4]);
    sbix.extend_from_slice(b"png ");
    sbix.extend(png);

    let tables = [(b"head", head.as_slice()), (b"maxp", &maxp), (b"sbix", &sbix)];
    let mut bytes = vec![0_u8; 12 + 16 * tables.len()];
    bytes[..4].copy_from_slice(&0x10000_u32.to_be_bytes());
    bytes[4..6].copy_from_slice(&(tables.len() as u16).to_be_bytes());
    for (index, (tag, data)) in tables.into_iter().enumerate() {
        let offset = bytes.len() as u32;
        let entry = 12 + index * 16;
        bytes[entry..entry + 4].copy_from_slice(tag);
        bytes[entry + 8..entry + 12].copy_from_slice(&offset.to_be_bytes());
        bytes[entry + 12..entry + 16].copy_from_slice(&(data.len() as u32).to_be_bytes());
        bytes.extend_from_slice(data);
        bytes.resize(bytes.len().next_multiple_of(4), 0);
    }
    bytes.into()
}

#[test]
fn pixel_aligned_requests_use_exact_sub_cells_and_bound_phase_count_under_pressure() {
    let device = DeviceAssets::new(1, 2);
    let font = font(CJK);
    let request = |ppem_px, subpixel_x, mode| GlyphRequest {
        glyph_id: CJK_GLYPH,
        physical_size: f32::from(ppem_px),
        resident_phase_position: None,
        pixel: Some(HintSpec { ppem_px, subpixel_x, mode }),
        foreground: [0, 0, 0, 255],
    };
    let mut first = device.begin().unwrap();
    let small = request(14, 1, GlyphHintMode::SmoothLight);
    assert_eq!(first.resolve_glyph(&font, small).unwrap(), GlyphBinding::Missing);
    let pending = first.finish().missing.unwrap();
    assert!(!device.outlines_ready(&pending));
    device.install_outlines(pending.prepare()).unwrap();
    assert!(device.outlines_ready(&pending));

    let mut resolve = device.begin_sync().unwrap();
    let GlyphBinding::Atlas { pixel: placed, uv, .. } = resolve.resolve_glyph(&font, small).unwrap() else {
        panic!("expected a hinted atlas glyph");
    };
    assert_eq!(placed.subpixel_x, 1);
    assert!(placed.size.into_iter().all(|edge| edge <= 14));
    assert_eq!(uv[2] - uv[0], placed.size[0] as f32 / 2048.0);
    assert_eq!(uv[3] - uv[1], placed.size[1] as f32 / 2048.0);

    let retina = request(32, 2, GlyphHintMode::None);
    let GlyphBinding::Atlas { pixel: placed, .. } = resolve.resolve_glyph(&font, retina).unwrap() else {
        panic!("expected an unhinted, pixel-aligned Retina atlas glyph");
    };
    assert_eq!(placed.subpixel_x, 2);
    let prepared = resolve.finish();
    assert!(prepared.assets.curves().next().is_none(), "CPU glyph masks never allocate curve space");
    assert_eq!(prepared.assets.glyph_uploads().len(), 2);
    let mask = &prepared.assets.glyph_uploads()[1];
    assert_eq!(mask.rect_px[2..], placed.size.map(|edge| edge + 2));
    let [w, h] = [mask.rect_px[2] as usize, mask.rect_px[3] as usize];
    for (y, row) in mask.pixels.chunks_exact(w).enumerate() {
        assert_eq!((row[0], row[w - 1]), (0, 0));
        if y == 0 || y == h - 1 {
            assert!(row.iter().all(|&value| value == 0));
        }
    }
    drop(prepared);

    device.set_memory_pressure(MemoryPressure::Warning);
    let mut pressured = device.begin_sync().unwrap();
    let GlyphBinding::Atlas { pixel: placed, .. } = pressured.resolve_glyph(&font, small).unwrap() else {
        panic!("expected a one-phase glyph");
    };
    assert_eq!(placed.subpixel_x, 0);
}

#[test]
fn a_scrolling_glyph_uses_the_nearest_resident_phase_without_an_upload() {
    let device = DeviceAssets::new(1, 2);
    let font = font(CJK);
    let request =
        |phase| GlyphRequest::pixel_aligned(CJK_GLYPH, HintSpec { ppem_px: 14, subpixel_x: phase, mode: GlyphHintMode::SmoothLight });
    let mut initial = device.begin_sync().unwrap();
    for phase in [0, 2] {
        initial.resolve_glyph(&font, request(phase)).unwrap();
    }
    let prepared = initial.finish();
    let token = GpuCompletionToken { device_gen: 1, submission: 1 };
    assert_eq!(prepared.assets.glyph_uploads().len(), 2);
    prepared.reservation.commit(token).unwrap();
    device.complete(token, true);

    let mut scrolling = device.begin().unwrap();
    let request_at_phase_three = GlyphRequest { resident_phase_position: Some(0.64), ..request(3) };
    let GlyphBinding::Atlas { pixel, .. } = scrolling.resolve_glyph(&font, request_at_phase_three).unwrap() else {
        panic!("expected a resident mask during scrolling");
    };
    assert_eq!(pixel.subpixel_x, 2);
    let scrolling = scrolling.finish();
    assert!(scrolling.assets.glyph_uploads().is_empty());
    assert!(scrolling.missing.is_none());

    let mut settled = device.begin_sync().unwrap();
    let GlyphBinding::Atlas { pixel, .. } = settled.resolve_glyph(&font, request_at_phase_three).unwrap() else {
        panic!("expected the nearest resident mask first");
    };
    assert_eq!(pixel.subpixel_x, 2);
    let GlyphBinding::Atlas { pixel, .. } = settled.resolve_glyph(&font, request(3)).unwrap() else {
        panic!("expected the exact mask once scrolling stops");
    };
    assert_eq!(pixel.subpixel_x, 3);
    // A phase queued earlier in the same frame is preferred to a resident substitute.
    let GlyphBinding::Atlas { pixel, .. } = settled.resolve_glyph(&font, request_at_phase_three).unwrap() else {
        panic!("expected the exact mask already bound in this frame");
    };
    assert_eq!(pixel.subpixel_x, 3);
    assert_eq!(settled.finish().assets.glyph_uploads().len(), 1);

    let mut exact_first = device.begin_sync().unwrap();
    for glyph in [request(3), request_at_phase_three] {
        let GlyphBinding::Atlas { pixel, .. } = exact_first.resolve_glyph(&font, glyph).unwrap() else {
            panic!("expected the exact mask");
        };
        assert_eq!(pixel.subpixel_x, 3);
    }
    assert_eq!(exact_first.finish().assets.glyph_uploads().len(), 1);
}
