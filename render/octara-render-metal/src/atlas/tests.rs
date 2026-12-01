use super::{AtlasHandle, AtlasLimits, AtlasSampleScratch, Atlases, SampleBinding};
use objc2::rc::autoreleasepool;
use objc2_metal::{MTLCommandBuffer, MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice};
use octara_model::{
    geometry::{Point, Rect, Size},
    identity::NodeId,
    paint::{FontFace, FontId, FrameScene, Glyph, GlyphRun, Image, ImagePaint, Item, Part},
    theme::Color,
};
use octara_render::plan::{DrawSample, ResourcePlan, TargetInfo, plan_frame};

fn image_sample(width: u32) -> DrawSample {
    let bounds = Rect::new(0.0, 0.0, width as f32, 1.0);
    DrawSample::Image(ImagePaint {
        source: NodeId::default(),
        image: Image::rgba(width, 1, [255, 0, 0, 255].repeat(width as usize)).sample(),
        rect: bounds,
        bounds,
        radius: [0.0; 4],
        opacity: 1.0,
    })
}

#[test]
fn abandoned_uploads_advance_array_identity_and_committed_uploads_are_reused() {
    autoreleasepool(|_| {
        let Some(device) = MTLCreateSystemDefaultDevice() else {
            assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a Metal device is required");
            return;
        };
        let queue = device.newCommandQueue().unwrap();
        let resources = ResourcePlan { samples: vec![image_sample(1)], ..ResourcePlan::default() };
        let mut atlases = Atlases::default();
        let abandoned = queue.commandBuffer().unwrap();
        let first = atlases.prepare(&device, &abandoned, &resources).unwrap();
        let [SampleBinding::Image(first_region)] = first.samples.as_slice() else { panic!("expected one image") };
        assert!(first.upload_bytes > 0);
        drop(abandoned);

        let submitted = queue.commandBuffer().unwrap();
        assert!(atlases.retire_invalid_writes(&submitted));
        let second = atlases.prepare(&device, &submitted, &resources).unwrap();
        let [SampleBinding::Image(second_region)] = second.samples.as_slice() else { panic!("expected one image") };
        assert!(second_region.array > first_region.array);
        assert_eq!(second.upload_bytes, first.upload_bytes);
        submitted.commit();

        let later = queue.commandBuffer().unwrap();
        assert!(!atlases.retire_invalid_writes(&later));
        let reused = atlases.prepare(&device, &later, &resources).unwrap();
        let [SampleBinding::Image(reused_region)] = reused.samples.as_slice() else { panic!("expected one image") };
        assert_eq!(reused_region.array, second_region.array);
        assert_eq!(reused.upload_bytes, 0);
        submitted.waitUntilCompleted();
    });
}

#[test]
fn cached_handles_survive_misses_and_account_for_cache_only_frames() {
    autoreleasepool(|_| {
        let Some(device) = MTLCreateSystemDefaultDevice() else {
            assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a Metal device is required");
            return;
        };
        let queue = device.newCommandQueue().unwrap();
        let mut atlases = Atlases::default();
        // Each strip has a 2048 × 192 packed footprint. Twenty fill both layers.
        let resources = ResourcePlan { samples: (0..20).map(|_| image_sample(1920)).collect(), ..ResourcePlan::default() };
        let first = queue.commandBuffer().unwrap();
        let initial = atlases.prepare(&device, &first, &resources).unwrap();
        let hot = initial.handles[0].unwrap();
        let cold = initial.handles[1].unwrap();
        assert!(atlases.validate_handles(&[hot, cold]));
        let epoch = atlases.epoch();
        first.commit();

        let next = queue.commandBuffer().unwrap();
        assert!(!atlases.retire_invalid_writes(&next));
        let resources = ResourcePlan { samples: vec![image_sample(1920)], ..ResourcePlan::default() };
        let mixed = atlases.prepare_with_cached_handles(&device, &next, &resources, &[], &[hot]).unwrap();
        let [Some(replacement)] = mixed.handles.as_slice() else { panic!("expected one replacement handle") };
        assert!(mixed.upload_bytes > 0);
        assert_eq!(mixed.atlas_bytes, initial.atlas_bytes);
        assert!(atlases.validate_handles(&[hot, *replacement]));
        assert!(!atlases.validate_handles(&[cold]));
        assert_ne!(atlases.epoch(), epoch);
        let epoch = atlases.epoch();
        next.commit();

        let later = queue.commandBuffer().unwrap();
        assert!(!atlases.retire_invalid_writes(&later));
        let cached = atlases.prepare_with_cached_handles(&device, &later, &ResourcePlan::default(), &[], &[hot, hot]).unwrap();
        assert!(cached.samples.is_empty());
        assert!(cached.handles.is_empty());
        assert_eq!(cached.atlas_bytes, initial.atlas_bytes);
        assert_eq!(cached.upload_bytes, 0);
        assert_eq!(atlases.epoch(), epoch);
        next.waitUntilCompleted();
    });
}

#[test]
fn glyph_churn_uploads_only_replacement_tiles_on_metal() {
    const EDGE: u32 = 128;
    const INITIAL: usize = (EDGE as usize / 16).pow(2);
    const FRAMES: usize = 200;
    autoreleasepool(|_| {
        let Some(device) = MTLCreateSystemDefaultDevice() else {
            assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a Metal device is required");
            return;
        };
        let queue = device.newCommandQueue().unwrap();
        let font = FontFace { id: FontId(1), data: octara_fonts::cjk::REGULAR.into(), index: 0 };
        let glyph = u32::from(swash::FontRef::from_index(&font.data, 0).unwrap().charmap().map('\u{4e16}'));
        assert_ne!(glyph, 0);
        let glyphs: std::sync::Arc<[Glyph]> = [Glyph { id: glyph, x: 0.0, y: 0.0, source_end: 1 }].into();
        let parts = (0..INITIAL + FRAMES)
            .map(|index| {
                Part::item(Item::Glyphs(GlyphRun {
                    source: NodeId::default(),
                    font: font.clone(),
                    size: 12.0 + index as f32 / 1024.0,
                    coords: Vec::new(),
                    embolden: false,
                    skew: 0.0,
                    color: Color::WHITE,
                    colors: None,
                    origin: Point::new(1.0, 16.0),
                    glyphs: glyphs.clone(),
                }))
            })
            .collect();
        let list = FrameScene::new(Size::new(EDGE as f32, EDGE as f32), Color::TRANSPARENT, parts);
        let target = TargetInfo { extent: [EDGE; 2], scale: 1.0, max_texture_dimension: EDGE, copyable: false, encode_output: false };
        let mut resources = plan_frame(&list, target).resources;
        assert_eq!(resources.samples.len(), INITIAL + FRAMES);
        assert!(resources.samples.iter().all(|sample| {
            matches!(sample, DrawSample::Glyph(glyph) if (1..=16).contains(&glyph.image.width) && (1..=16).contains(&glyph.image.height))
        }));
        let replacements = resources.samples.split_off(INITIAL);
        let limits = AtlasLimits { max_dimension: EDGE, max_layers: 1 };
        let mut atlases = Atlases::default();
        let mut scratch = AtlasSampleScratch::default();
        let first = queue.commandBuffer().unwrap();
        atlases.allocator.begin_frame();
        atlases.prepare_frame(&device, &first, &resources, (&[], &[]), limits, &mut scratch).unwrap();
        atlases.finish_frame();
        first.commit();
        let hot = scratch.handles()[0].unwrap();
        assert_eq!(atlases.arrays.len(), 1);
        let array = *atlases.arrays.keys().next().unwrap();
        let mut uploaded = 0;
        for sample in replacements {
            let DrawSample::Glyph(glyph) = &sample else { unreachable!() };
            let bytes = u64::from(glyph.image.width * glyph.image.height * 4);
            let resources = ResourcePlan { samples: vec![sample], ..ResourcePlan::default() };
            let command = queue.commandBuffer().unwrap();
            assert!(!atlases.retire_invalid_writes(&command));
            atlases.allocator.begin_frame();
            let (_, upload_bytes) = atlases.prepare_frame(&device, &command, &resources, (&[], &[hot]), limits, &mut scratch).unwrap();
            atlases.finish_frame();
            assert_eq!(upload_bytes, bytes);
            uploaded += upload_bytes;
            assert_eq!(atlases.arrays.len(), 1);
            assert!(atlases.arrays.contains_key(&array));
            assert!(atlases.validate_handles(&[hot, scratch.handles()[0].unwrap()]));
            command.commit();
            command.waitUntilCompleted();
            assert_eq!(command.status(), objc2_metal::MTLCommandBufferStatus::Completed);
        }
        assert_eq!(atlases.resident_bytes(), u64::from(EDGE * EDGE * 4));
        eprintln!("Metal glyph churn: {FRAMES} replacement frames, {uploaded} uploaded bytes, 0 full-atlas wipes");
    });
}

#[test]
fn invalid_cached_handle_preserves_other_resident_samples() {
    autoreleasepool(|_| {
        let Some(device) = MTLCreateSystemDefaultDevice() else {
            assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a Metal device is required");
            return;
        };
        let queue = device.newCommandQueue().unwrap();
        let mut atlases = Atlases::default();
        let resources = ResourcePlan { samples: vec![image_sample(1)], ..ResourcePlan::default() };
        let first = queue.commandBuffer().unwrap();
        let initial = atlases.prepare(&device, &first, &resources).unwrap();
        let handle = initial.handles[0].unwrap();
        let stale = AtlasHandle { slot: u32::MAX, epoch: 0 };
        assert!(!atlases.validate_handles(&[handle, stale]));
        let epoch = atlases.epoch();
        first.commit();

        let next = queue.commandBuffer().unwrap();
        assert!(!atlases.retire_invalid_writes(&next));
        let result = atlases.prepare_with_cached_handles(&device, &next, &ResourcePlan::default(), &[], &[handle, stale]);
        assert!(result.is_err());
        assert_eq!(atlases.resident_bytes(), initial.atlas_bytes);
        assert_eq!(atlases.epoch(), epoch);
        assert!(atlases.validate_handles(&[handle]));

        let retry = atlases.prepare_with_handles(&device, &next, &resources, &initial.handles).unwrap();
        assert_eq!(retry.handles, initial.handles);
        assert_eq!(retry.upload_bytes, 0);
        next.commit();
        next.waitUntilCompleted();
    });
}
