use super::*;
use crate::plan::GlyphRequest;
use octara_model::{
    geometry::Rect,
    identity::NodeId,
    paint::{FillRule, FontFace, FontId, GlyphRun, Image, ImagePaint, Path, PathStyle, Transform},
    theme::Color,
};

const LIMITS: AtlasLimits = AtlasLimits { max_dimension: 16_384, max_layers: 2 };

#[test]
fn skyline_places_aligned_tiles_and_reclaims_buried_space() {
    let mut packer = Skyline::new([8; 2]);
    let left = packer.allocate([3, 4], 1).unwrap();
    assert_eq!(left.origin, [0; 2]);
    assert!(packer.allocate([5; 2], 4).is_none());
    let right = packer.allocate([4; 2], 4).unwrap();
    assert_eq!(right.origin, [4, 0]);
    let upper = packer.allocate([8, 4], 1).unwrap();
    assert_eq!(upper.origin, [0, 4]);
    assert_eq!(packer.allocate([1, 4], 1).unwrap().origin, [3, 0]);

    packer.release(left);
    let reused = packer.allocate([3, 4], 1).unwrap();
    assert_eq!(reused.origin, left.origin);
    assert!(packer.allocate([1; 2], 1).is_none());
}

#[test]
fn image_mips_filter_premultiplied_light_and_repeat_their_edges() {
    let rgba: Arc<[u8]> = [255, 0, 0, 255, 0, 0, 255, 0].into();
    let mut levels = ImageMips::new([2, 1], &rgba, true, 1).unwrap();
    let base = levels.next().unwrap();
    assert_eq!(&*base.pixels, &[255, 0, 0, 255, 0, 0, 0, 0]);
    let level = levels.next().unwrap();
    assert_eq!(level.size, [1, 1]);
    assert_eq!(&*level.pixels, &[188, 0, 0, 128]);
    assert_eq!(&*level.with_gutter().pixels, &[188, 0, 0, 128].repeat(9));
    assert!(levels.next().is_none());
}

#[test]
fn padded_images_keep_dirty_uploads_when_a_shared_array_does_not_fit() {
    let size = [17, 9];
    let texels = (size[0] * size[1]) as usize;
    let mut rgba = [255, 0, 0, 255, 0, 0, 255, 128].repeat(texels.div_ceil(2));
    rgba.truncate(texels * 4);
    let pixels = rgba.into();
    let (footprint, lod) = packed_image_layout(size, IMAGE_ATLAS_EDGE).unwrap();
    let mut spill = AtlasAllocator { frame_limit: AtlasFamily::Image.layer_bytes(footprint, lod), ..AtlasAllocator::default() };
    let mut shared = AtlasAllocator::default();
    for atlas in [&mut shared, &mut spill] {
        atlas.begin_frame();
        let mut region = atlas.reserve(LIMITS, AtlasFamily::Image, size).unwrap();
        atlas.stage_image(&mut region, &pixels).unwrap();
        assert_eq!((region.origin, region.max_lod), ([1 << lod; 2], lod));
        assert!(!region.opaque);
    }
    assert!(spill.frame_bytes() < shared.frame_bytes());
    assert_eq!(spill.upload_bytes(), shared.upload_bytes());
    assert_eq!(spill.uploads().len(), usize::from(lod) + 1);
    for (packed, dedicated) in shared.uploads().iter().zip(spill.uploads()) {
        assert_eq!((packed.level, packed.origin, packed.size), (dedicated.level, dedicated.origin, dedicated.size));
        assert_eq!((packed.stride, packed.offset, &packed.pixels), (dedicated.stride, dedicated.offset, &dedicated.pixels));
    }
}

#[test]
fn regions_share_array_layers_and_discard_preserves_committed_neighbors() {
    let edge = AtlasFamily::Mask.edge(LIMITS.max_dimension);
    let mut atlas = AtlasAllocator::default();
    let place = |atlas: &mut AtlasAllocator, size| atlas.reserve(LIMITS, AtlasFamily::Mask, size).unwrap();

    atlas.begin_frame();
    let keep = place(&mut atlas, [edge / 2, edge]);
    let cold = place(&mut atlas, [edge / 2, edge]);
    let other_layer = place(&mut atlas, [edge, edge]);
    assert_eq!((keep.array, keep.layer), (cold.array, cold.layer));
    assert_eq!(other_layer.array, cold.array);
    assert_ne!(other_layer.layer, keep.layer);
    atlas.commit_uploads();
    atlas.finish_frame();

    atlas.begin_frame();
    atlas.touch(keep).unwrap();
    atlas.touch(other_layer).unwrap();
    let replacement = place(&mut atlas, [edge / 2, edge]);
    assert_eq!((replacement.array, replacement.layer, replacement.origin), (cold.array, cold.layer, cold.origin));
    assert!(!atlas.slots.contains_key(&cold.id));
    assert_ne!(replacement.id, cold.id);
    atlas.finish_frame();
    assert!(!atlas.slots.contains_key(&replacement.id));
    assert!(atlas.slots.contains_key(&keep.id));
    assert!(atlas.slots.contains_key(&other_layer.id));
    assert_eq!(atlas.frame_bytes(), 2 * u64::from(edge).pow(2));
}

#[test]
fn frame_budget_and_cold_eviction_keep_touched_arrays() {
    let width = 1025;
    let bytes = u64::from(width) * 4;
    let mut atlas = AtlasAllocator { cache_limit: bytes, frame_limit: 2 * bytes, ..AtlasAllocator::default() };
    let place = |atlas: &mut AtlasAllocator| atlas.reserve(LIMITS, AtlasFamily::Glyph, [width, 1]);
    atlas.begin_frame();
    let first = place(&mut atlas).unwrap();
    let second = place(&mut atlas).unwrap();
    atlas.commit_uploads();
    atlas.finish_frame();
    assert!(atlas.slots.contains_key(&first.id));
    assert_eq!(atlas.frame_bytes(), 2 * bytes);

    atlas.begin_frame();
    atlas.touch(second).unwrap();
    let staged = place(&mut atlas).unwrap();
    assert_ne!(staged.array, first.array);
    assert!(matches!(place(&mut atlas), Err(AtlasError::TextureBudget { .. })));
    atlas.finish_frame();
    assert_eq!(atlas.retired_arrays().collect::<Vec<_>>(), [staged.array, first.array]);
    assert!(atlas.slots.contains_key(&second.id));
    assert_eq!((atlas.frame_bytes(), atlas.upload_bytes()), (bytes, 0));
}

#[test]
fn pressure_retains_the_atlas_working_set_and_retires_cold_arrays() {
    let width = 1025;
    let bytes = u64::from(width) * 4;
    let mut atlas = AtlasAllocator { cache_limit: 4 * bytes, frame_limit: 4 * bytes, ..AtlasAllocator::default() };
    atlas.begin_frame();
    let place = |atlas: &mut AtlasAllocator| atlas.reserve(LIMITS, AtlasFamily::Glyph, [width, 1]).unwrap();
    let [first, second, live] = [place(&mut atlas), place(&mut atlas), place(&mut atlas)];
    atlas.commit_uploads();
    atlas.finish_frame();
    atlas.begin_frame();
    atlas.touch(live).unwrap();
    atlas.finish_frame();

    atlas.trim_memory(&mut CacheTrim::new(MemoryPressure::Warning, false));
    assert_eq!(atlas.retained_bytes(), 2 * bytes);
    assert_eq!(atlas.retired_arrays().collect::<Vec<_>>(), [first.array]);
    atlas.trim_memory(&mut CacheTrim::new(MemoryPressure::Critical, false));
    assert_eq!(atlas.retained_bytes(), bytes);
    assert_eq!(atlas.retired_arrays().collect::<Vec<_>>(), [second.array]);
    assert!(atlas.slots.contains_key(&live.id));
    atlas.trim_memory(&mut CacheTrim::new(MemoryPressure::Normal, false));
    assert_eq!(atlas.pressure, MemoryPressure::Normal);
}

#[test]
fn invalid_reservations_preserve_usable_state() {
    let mut atlas = AtlasAllocator::default();
    atlas.begin_frame();
    assert!(matches!(atlas.reserve(LIMITS, AtlasFamily::Image, [16_385, 1]), Err(AtlasError::TextureSize { .. })));
    assert!(matches!(atlas.reserve(LIMITS, AtlasFamily::Image, [16_384; 2]), Err(AtlasError::TextureBudget { .. })));
    assert!(atlas.new_arrays().is_empty());
    assert!(atlas.reserve(LIMITS, AtlasFamily::Image, [1; 2]).is_ok());
}

#[test]
fn identical_sample_keys_upload_and_pin_once_per_frame() {
    let mut atlas = AtlasAllocator::default();
    let bounds = Rect::new(0.0, 0.0, 1.0, 1.0);
    let image = ImagePaint {
        source: NodeId::default(),
        image: Image::rgba(1, 1, [255, 0, 0, 255]).sample(),
        rect: bounds,
        bounds,
        radius: [0.0; 4],
        opacity: 1.0,
    };
    let requests = [DrawSample::Image(image.clone()), DrawSample::Image(image)];
    atlas.begin_frame();
    let bindings = atlas.prepare_samples(LIMITS, &requests).unwrap();
    let [SampleBinding::Image(first), SampleBinding::Image(second)] = bindings.as_slice() else { panic!("expected two image bindings") };
    assert_eq!(first.id, second.id);
    assert_eq!(atlas.uploads().len(), 1);
    assert_eq!(atlas.arrays[atlas.slots[&first.id].array].as_ref().unwrap().active, 1);
    atlas.commit_uploads();
    atlas.finish_frame();

    atlas.begin_frame();
    let bindings = atlas.prepare_samples(LIMITS, &requests).unwrap();
    let [SampleBinding::Image(reused), SampleBinding::Image(again)] = bindings.as_slice() else { panic!("expected two image bindings") };
    assert_eq!((reused.id, again.id), (first.id, first.id));
    assert!(atlas.uploads().is_empty());
    assert_eq!(atlas.arrays[atlas.slots[&first.id].array].as_ref().unwrap().active, 1);
}

#[test]
fn earlier_misses_reclaim_cold_tiles_and_keep_later_hits() {
    let mut atlas = AtlasAllocator::default();
    let limits = AtlasLimits { max_dimension: 16, max_layers: 2 };
    let image = |value| {
        let bounds = Rect::new(0.0, 0.0, 4.0, 4.0);
        ImagePaint {
            source: NodeId::default(),
            image: Image::rgba(4, 4, [value; 64]).sample(),
            rect: bounds,
            bounds,
            radius: [0.0; 4],
            opacity: 1.0,
        }
    };
    let keep = image(1);
    let cold = image(2);
    let replacement = image(3);

    atlas.begin_frame();
    let (bindings, handles) =
        atlas.prepare_samples_with_handles(limits, &[DrawSample::Image(keep.clone()), DrawSample::Image(cold.clone())], &[]).unwrap();
    let [SampleBinding::Image(first), SampleBinding::Image(second)] = bindings.as_slice() else { panic!("expected two image bindings") };
    let [Some(keep_handle), Some(cold_handle)] = handles.as_slice() else { panic!("expected two image handles") };
    assert_eq!(first.array, second.array);
    assert_ne!(first.layer, second.layer);
    atlas.commit_uploads();
    atlas.finish_frame();

    atlas.begin_frame();
    let (bindings, handles) = atlas
        .prepare_samples_with_handles(
            limits,
            &[DrawSample::Image(replacement), DrawSample::Image(keep.clone())],
            &[None, Some(*keep_handle)],
        )
        .unwrap();
    let [SampleBinding::Image(staged), SampleBinding::Image(reused)] = bindings.as_slice() else { panic!("expected two image bindings") };
    let [Some(staged_handle), Some(reused_handle)] = handles.as_slice() else { panic!("expected two image handles") };
    assert_eq!(reused_handle, keep_handle);
    assert_eq!(staged_handle.slot, cold_handle.slot);
    assert_ne!(staged_handle.epoch, cold_handle.epoch);
    assert!(atlas.validate_handle(*cold_handle).is_none());
    assert_eq!(reused.id, first.id);
    assert_eq!((staged.array, staged.layer, staged.origin), (second.array, second.layer, second.origin));
    assert_ne!(staged.id, second.id);
    atlas.finish_frame();
    assert!(atlas.validate_handle(*staged_handle).is_none());

    atlas.begin_frame();
    let (bindings, handles) = atlas
        .prepare_samples_with_handles(
            limits,
            &[DrawSample::Image(cold), DrawSample::Image(keep)],
            &[Some(*cold_handle), Some(*keep_handle)],
        )
        .unwrap();
    let [SampleBinding::Image(restaged), SampleBinding::Image(reused)] = bindings.as_slice() else { panic!("expected two image bindings") };
    let [Some(restaged_handle), Some(reused_handle)] = handles.as_slice() else { panic!("expected two image handles") };
    assert_eq!(reused_handle, keep_handle);
    assert_eq!(restaged_handle.slot, staged_handle.slot);
    assert_ne!(restaged_handle.epoch, staged_handle.epoch);
    assert_eq!(reused.id, first.id);
    assert_eq!((restaged.array, restaged.layer), (second.array, second.layer));
    assert_ne!(restaged.id, staged.id);
    assert_ne!(restaged.id, second.id);
}

fn path_sample(width: f32, height: f32) -> DrawSample {
    let bounds = Rect::new(0.0, 0.0, width, height);
    let path = PathPaint {
        source: NodeId::default(),
        path: Path::rect(bounds),
        transform: Transform::IDENTITY,
        style: PathStyle::Fill(FillRule::NonZero),
        color: Color::WHITE,
        gradient: None,
        bounds,
    };
    let placed = paths::place(&path, 1.0, (0.0, 0.0, width, height)).unwrap();
    DrawSample::Path(path, placed)
}

#[test]
fn tiled_handle_pins_every_array_once_and_fails_atomically_over_budget() {
    let mut atlas = AtlasAllocator::default();
    let limits = AtlasLimits { max_dimension: 16, max_layers: 1 };
    let requests = [path_sample(32.0, 16.0)];
    atlas.begin_frame();
    let (bindings, hints) = atlas.prepare_samples_with_handles(limits, &requests, &[]).unwrap();
    let [SampleBinding::Path(first)] = bindings.as_slice() else { panic!("expected a path binding") };
    let [left, right] = first.as_ref() else { panic!("expected two tiles") };
    assert_ne!(left.region.array, right.region.array);
    assert_eq!((left.offset, right.offset), ([0, 0], [16, 0]));
    let handle = hints[0].unwrap();
    let bytes = atlas.frame_bytes();
    atlas.commit_uploads();
    atlas.finish_frame();

    atlas.begin_frame();
    atlas.frame_limit = bytes / 2;
    assert!(matches!(atlas.pin_handle(handle), Err(AtlasError::TextureBudget { .. })));
    assert_eq!(atlas.frame_bytes(), 0);
    assert!(atlas.validate_handle(handle).is_some());

    atlas.frame_limit = bytes;
    let (bindings, handles) = atlas.prepare_samples_with_handles(limits, &requests, &hints).unwrap();
    let [SampleBinding::Path(reused)] = bindings.as_slice() else { panic!("expected a path binding") };
    assert!(Arc::ptr_eq(first, reused));
    assert_eq!(handles, hints);
    assert_eq!(atlas.frame_bytes(), bytes);
    assert!(atlas.uploads().is_empty());
    assert!(atlas.pin_handle(handle).unwrap().is_some());
    assert!(atlas.arrays.iter().flatten().all(|array| array.active == 1));
}

#[test]
fn retiring_one_array_invalidates_the_entire_tiled_handle() {
    let mut atlas = AtlasAllocator { cache_limit: 16 * 16, ..AtlasAllocator::default() };
    let limits = AtlasLimits { max_dimension: 16, max_layers: 1 };
    let requests = [path_sample(17.0, 16.0), path_sample(15.0, 16.0)];
    atlas.begin_frame();
    let (bindings, hints) = atlas.prepare_samples_with_handles(limits, &requests, &[]).unwrap();
    let [SampleBinding::Path(tiles), SampleBinding::Path(neighbor_tiles)] = bindings.as_slice() else {
        panic!("expected two path bindings")
    };
    assert_eq!(tiles[1].region.array, neighbor_tiles[0].region.array);
    atlas.commit_uploads();
    atlas.finish_frame();

    atlas.begin_frame();
    assert!(atlas.pin_handle(hints[1].unwrap()).unwrap().is_some());
    atlas.finish_frame();
    assert_eq!(atlas.retired_arrays().collect::<Vec<_>>(), [tiles[0].region.array]);
    assert!(atlas.slots.contains_key(&tiles[1].region.id));
    assert!(atlas.validate_handle(hints[0].unwrap()).is_none());
    assert!(atlas.validate_handle(hints[1].unwrap()).is_some());

    atlas.begin_frame();
    let (bindings, handles) = atlas.prepare_samples_with_handles(limits, &requests, &hints).unwrap();
    let [SampleBinding::Path(restaged), SampleBinding::Path(reused)] = bindings.as_slice() else { panic!("expected two path bindings") };
    assert_eq!(handles[1], hints[1]);
    assert_ne!(handles[0], hints[0]);
    assert_ne!(restaged[0].region.array, tiles[0].region.array);
    assert!(Arc::ptr_eq(neighbor_tiles, reused));
    assert_eq!(atlas.uploads().len(), 2);
}

fn glyph_sample(glyph: u32, data: &[u8]) -> DrawSample {
    let run = GlyphRun {
        source: NodeId::default(),
        font: FontFace { id: FontId(1), data: [].as_slice().into(), index: 0 },
        size: 1.0,
        coords: Vec::new(),
        embolden: false,
        skew: 0.0,
        color: Color::WHITE,
        colors: None,
        origin: Default::default(),
        glyphs: [].into(),
    };
    DrawSample::Glyph(GlyphRequest {
        key: GlyphKey::new(&run, glyph, run.size, 0),
        image: GlyphImage { left: 0, top: 0, width: 1, height: 1, color: false, data: data.into() },
        pos: [0.0; 2],
        vector_scale: 0.0,
        outline_size: None,
        color: u32::MAX,
        byte_end: 0,
        reveal_slot: 0,
    })
}

fn glyph_tile(key: u32, width: u32, height: u32) -> DrawSample {
    let DrawSample::Glyph(mut request) = glyph_sample(key, &[]) else { unreachable!() };
    request.image.width = width;
    request.image.height = height;
    request.image.data = vec![255; (width * height) as usize].into();
    DrawSample::Glyph(request)
}

#[test]
fn glyph_churn_reclaims_one_band_slot_and_keeps_hot_handles() {
    const EDGE: u32 = 128;
    const TILES: u32 = (EDGE / 16).pow(2);
    let limits = AtlasLimits { max_dimension: EDGE, max_layers: 1 };
    let mut atlas = AtlasAllocator { cache_limit: u64::from(EDGE * EDGE * 4), ..AtlasAllocator::default() };
    let initial: Vec<_> = (0..TILES).map(|key| glyph_tile(key, 16, 16)).collect();

    atlas.begin_frame();
    let (bindings, handles) = atlas.prepare_samples_with_handles(limits, &initial, &[]).unwrap();
    let SampleBinding::Glyph(hot_region) = bindings[0] else { panic!("expected a glyph binding") };
    let hot = handles[0].unwrap();
    atlas.commit_uploads();
    atlas.finish_frame();

    for key in TILES..TILES + 1_000 {
        atlas.begin_frame();
        let (_bindings, placed) =
            atlas.prepare_samples_with_handles(limits, &[glyph_tile(key, 16, 16), glyph_tile(0, 16, 16)], &[None, Some(hot)]).unwrap();
        let SampleBinding::Glyph(region) = atlas.validate_handle(placed[0].unwrap()).unwrap() else { panic!("expected a glyph binding") };
        assert_eq!(placed[1], Some(hot));
        assert_eq!(region.array, hot_region.array);
        assert_eq!(atlas.uploads().len(), 1);
        assert_eq!(atlas.upload_bytes(), 16 * 16 * 4);
        assert_eq!(atlas.slots.len(), TILES as usize);
        assert!(atlas.new_arrays().is_empty());
        atlas.commit_uploads();
        atlas.finish_frame();
        assert_eq!(atlas.retired_arrays().count(), 0);
    }
    assert!(atlas.validate_handle(hot).is_some());
    let first_band = (EDGE / 16) as usize;
    assert!(handles[1..first_band].iter().flatten().all(|&handle| atlas.validate_handle(handle).is_none()));
    assert!(handles[first_band..].iter().flatten().all(|&handle| atlas.validate_handle(handle).is_some()));
}

#[test]
fn oversized_glyphs_share_their_own_shelf_page() {
    let limits = AtlasLimits { max_dimension: 256, max_layers: 1 };
    let mut atlas = AtlasAllocator::default();
    let requests = [glyph_tile(1, 16, 16), glyph_tile(2, 8, 131), glyph_tile(3, 8, 129)];
    atlas.begin_frame();
    let placements = atlas.prepare_samples(limits, &requests).unwrap();
    let [SampleBinding::Glyph(small), SampleBinding::Glyph(tall), SampleBinding::Glyph(next)] = placements.as_slice() else {
        panic!("expected glyph bindings");
    };
    assert_ne!(small.array, tall.array);
    assert_eq!(tall.array, next.array);
    assert_eq!(tall.origin, [0, 0]);
    assert_eq!(next.origin, [8, 0]);
    assert_eq!(next.size, [8, 129]);
}

#[test]
fn failed_upload_discards_provisional_handles_and_clear_keeps_generations_distinct() {
    let mut atlas = AtlasAllocator::default();
    let limits = AtlasLimits { max_dimension: 16, max_layers: 1 };
    let keep = [glyph_sample(1, &[255])];
    let staged = [glyph_sample(2, &[255])];
    let invalid = [glyph_sample(3, &[])];
    atlas.begin_frame();
    let (_, committed) = atlas.prepare_samples_with_handles(limits, &keep, &[]).unwrap();
    atlas.commit_uploads();
    atlas.finish_frame();

    atlas.begin_frame();
    atlas.pin_handle(committed[0].unwrap()).unwrap().unwrap();
    let committed_bytes = atlas.frame_bytes();
    let (_, provisional) = atlas.prepare_samples_with_handles(limits, &staged, &[]).unwrap();
    assert!(matches!(atlas.prepare_samples_with_handles(limits, &invalid, &[]), Err(AtlasError::UploadSource)));
    atlas.finish_frame();
    assert_eq!(atlas.upload_bytes(), 0);
    assert_eq!(atlas.frame_bytes(), committed_bytes);
    assert!(atlas.validate_handle(committed[0].unwrap()).is_some());
    assert!(atlas.validate_handle(provisional[0].unwrap()).is_none());

    atlas.clear();
    assert!(atlas.validate_handle(committed[0].unwrap()).is_none());
    atlas.begin_frame();
    let (_, fresh) = atlas.prepare_samples_with_handles(limits, &keep, &committed).unwrap();
    let (fresh, previous) = (fresh[0].unwrap(), committed[0].unwrap());
    assert_eq!(fresh.slot, previous.slot);
    assert_ne!(fresh.epoch, previous.epoch);
    assert_eq!(atlas.uploads().len(), 1);
    assert!(atlas.pin_handle(AtlasHandle { slot: u32::MAX, epoch: 0 }).unwrap().is_none());
}
