#![cfg(any(target_os = "macos", target_os = "ios"))]

use std::sync::{Arc, Mutex};

use octara_model::paint::{FontFace, FontId};
use octara_render::{
    GpuScene,
    abi::{GlyphPayload, PRIMS_PER_PAGE, PrimHeader, PrimKind, SpatialExtra, SpatialNode},
};
use octara_render_metal::{GpuContext, WindowGpuState, capture};
use skrifa::{FontRef, MetadataProvider};

static DEVICE_TEST: Mutex<()> = Mutex::new(());

fn gpu() -> Option<Arc<GpuContext>> {
    match GpuContext::system_default() {
        Ok(gpu) => Some(gpu),
        Err(error) if std::env::var_os("OCTARA_REQUIRE_GPU").is_none() && error.diagnostic().is_some() => None,
        Err(error) => panic!("Metal required for glyph coverage: {error}"),
    }
}

fn cjk_ids(bytes: &[u8], count: usize) -> Vec<u32> {
    let font = FontRef::new(bytes).unwrap();
    let characters = font.charmap();
    let mut glyphs = Vec::new();
    for scalar in (0x4e00..=0x9fff).filter_map(char::from_u32) {
        if let Some(glyph) = characters.map(scalar)
            && !glyphs.contains(&glyph.to_u32())
        {
            glyphs.push(glyph.to_u32());
            if glyphs.len() == count {
                break;
            }
        }
    }
    assert_eq!(glyphs.len(), count);
    glyphs
}

fn glyph_scene(face_id: u64, bytes: &'static [u8], ids: &[u32], count: usize, columns: usize, size: f32) -> GpuScene {
    let mut scene = GpuScene::default();
    scene.fonts.push(FontFace { id: FontId(face_id), data: bytes.into(), index: 0 }.into());
    scene.spatial_nodes.push(SpatialNode::default());
    let glyphs = (0..count)
        .map(|index| {
            let x = (index % columns) as f32 * size;
            let y = (index / columns + 1) as f32 * size;
            let payload = GlyphPayload {
                rect: [x, y, x + size, y + size],
                color: 0xffff_ffff,
                font_id: 0,
                glyph_id: ids[index % ids.len()],
                font_size: size,
            };
            (PrimHeader::new(PrimKind::GlyphPrim, 0, 0, index as u32), payload.into())
        })
        .collect::<Vec<_>>();
    let bounds = [0.0, 0.0, columns as f32 * size, count.div_ceil(columns) as f32 * size];
    for page in glyphs.chunks(PRIMS_PER_PAGE) {
        scene.alloc_page(0, u32::MAX, bounds, page).unwrap();
    }
    scene
}

#[test]
fn cold_cjk_draws_ten_thousand_characters_and_warm_capture_has_no_misses() {
    let _device = DEVICE_TEST.lock().unwrap();
    let Some(gpu) = gpu() else { return };
    let font = octara_fonts::cjk::REGULAR;
    let ids = cjk_ids(font, 48);
    let _visible_window = WindowGpuState::new(gpu.clone()).unwrap();
    assert_eq!(gpu.glyph_atlas_bytes(), 0);
    let scene = glyph_scene(0x4c43_4a4b, font, &ids, 10_000, 100, 10.0);
    let cold = capture(gpu.clone(), &scene, 1000, 1000, 1.0, 0.0).unwrap();
    assert_eq!(cold.feedback.visible_alpha_count, 10_000);
    assert_eq!(cold.feedback.glyph_miss_count, ids.len() as u32);
    assert_eq!(gpu.glyph_atlas_bytes(), 4 * 1024 * 1024);
    let covered = cold.rgba.as_chunks::<4>().0.iter().filter(|pixel| pixel[3] > 100).count();
    assert!(covered > 100_000, "GPU rendered too little glyph coverage: {covered}");
    let warm = capture(gpu, &scene, 1000, 1000, 1.0, 0.1).unwrap();
    assert_eq!(warm.feedback.glyph_miss_count, 0);
    assert!(cold.rgba == warm.rgba, "warm atlas coverage changed");
    eprintln!("10,000 CJK characters, {} distinct outlines, cold whole frame {:.3} ms", ids.len(), cold.gpu_time.as_secs_f64() * 1000.0);
}

#[test]
fn large_and_transformed_glyphs_draw_curves_without_atlas_raster() {
    let _device = DEVICE_TEST.lock().unwrap();
    let Some(gpu) = gpu() else { return };
    let font = octara_fonts::cjk::REGULAR;
    let ids = cjk_ids(font, 8);
    let mut scene = glyph_scene(0x464f_4c4c, font, &ids, 8, 8, 12.0);
    let base = capture(gpu.clone(), &scene, 96, 16, 1.0, 0.0).unwrap();
    assert_eq!(base.feedback.glyph_miss_count, 8);
    scene.spatial_nodes[0].extra_id = 0;
    scene.spatial_extras.push(SpatialExtra { local_scale: [5.0; 2], ..SpatialExtra::default() });
    scene.spatial_nodes[0].flags |= octara_render::abi::SPATIAL_TRANSFORM_2D;
    scene.mark_descriptors_changed();
    let zoom = capture(gpu.clone(), &scene, 480, 72, 1.0, 0.1).unwrap();
    assert_eq!(zoom.feedback.glyph_miss_count, 0);
    assert_eq!(zoom.feedback.visible_alpha_count, 8);
    assert!(zoom.rgba.as_chunks::<4>().0.iter().filter(|pixel| pixel[3] > 190).count() > 1000);
    let large = glyph_scene(0x464f_4c4d, font, &ids, 8, 8, 60.0);
    let analytic = capture(gpu, &large, 480, 72, 1.0, 0.1).unwrap();
    assert_eq!(analytic.feedback.glyph_miss_count, 0);
    assert_similar_coverage(&zoom.rgba, &analytic.rgba);
}

#[test]
fn eight_font_instances_evict_old_slots_within_the_atlas_budget() {
    let _device = DEVICE_TEST.lock().unwrap();
    let Some(gpu) = gpu() else { return };
    let fonts = [octara_fonts::cjk::REGULAR, octara_fonts::cjk::SEMIBOLD];
    let ids = fonts.map(|font| cjk_ids(font, 512));
    let mut seed = GpuScene::default();
    for instance in 0..8 {
        let face = instance % fonts.len();
        seed.fonts.push(FontFace { id: FontId(0x5445_5854 + instance as u64), data: fonts[face].into(), index: 0 }.into());
        let fixtures = ids[face]
            .iter()
            .map(|&glyph_id| {
                let p =
                    GlyphPayload { rect: [0.0, 10.0, 10.0, 20.0], color: 0xffffffff, font_id: instance as u32, glyph_id, font_size: 10.0 };
                (PrimHeader::new(PrimKind::GlyphPrim, 0, 0, 0), p.into())
            })
            .collect::<Vec<_>>();
        for page in fixtures.chunks(PRIMS_PER_PAGE) {
            seed.alloc_page(0, u32::MAX, [0.0, 0.0, 20.0, 20.0], page).unwrap();
        }
    }
    let mut visible_window = WindowGpuState::new(gpu.clone()).unwrap();
    visible_window.update_scene(&seed).unwrap();
    assert_eq!(gpu.glyph_atlas_bytes(), 0);
    let frame = |instance: usize| {
        let face = instance % fonts.len();
        let scene = glyph_scene(0x5445_5854 + instance as u64, fonts[face], &ids[face], 512, 32, 10.0);
        capture(gpu.clone(), &scene, 320, 160, 1.0, instance as f64).unwrap()
    };
    let first = frame(0);
    assert_eq!(first.feedback.glyph_miss_count, 512);
    for instance in 1..8 {
        assert_eq!(frame(instance).feedback.glyph_miss_count, 512);
    }
    assert_eq!(frame(7).feedback.glyph_miss_count, 0);
    let reraster = frame(0);
    assert!(reraster.feedback.glyph_miss_count > 0);
    assert_similar_coverage(&reraster.rgba, &first.rgba);
    assert!(gpu.glyph_atlas_bytes() <= 16 * 1024 * 1024);
}

fn assert_similar_coverage(actual: &[u8], expected: &[u8]) {
    assert_eq!(actual.len(), expected.len());
    let differences = actual.as_chunks::<4>().0.iter().zip(expected.as_chunks::<4>().0).map(|(a, e)| a[3].abs_diff(e[3]));
    let (worst, different) = differences.fold((0, 0), |(max, different), delta| (max.max(delta), different + usize::from(delta > 2)));
    assert!(different == 0, "glyph coverage changed in {different} samples, max difference {worst}");
}

struct Timing(Arc<Mutex<Option<u64>>>);

impl octara_render::extensions::GpuProfilerHook for Timing {
    fn record(
        &mut self,
        _frame: u64,
        timings: octara_render::extensions::FrameGpuTimings,
        _slab: octara_render::extensions::SlabStats,
        _residency: octara_render::extensions::ResidencyStats,
    ) {
        *self.0.lock().unwrap() = Some(timings.prepare_ns);
    }
}

#[test]
fn cold_cjk_gpu_prepare_p50_meets_the_budget() {
    if std::env::var_os("OCTARA_BENCH_GPU").is_none() {
        return;
    }
    use objc2_metal::*;
    use octara_render_metal::FrameParameters;
    let _device = DEVICE_TEST.lock().unwrap();
    let Some(gpu) = gpu() else { return };
    let font = octara_fonts::cjk::REGULAR;
    let ids = cjk_ids(font, 48);
    let descriptor = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(MTLPixelFormat::RGBA8Unorm_sRGB, 1000, 1000, false)
    };
    descriptor.setStorageMode(MTLStorageMode::Private);
    descriptor.setUsage(MTLTextureUsage::RenderTarget);
    let target = gpu.device().newTextureWithDescriptor(&descriptor).unwrap();
    let recorded = Arc::new(Mutex::new(None));
    let mut window = WindowGpuState::new(gpu.clone()).unwrap();
    window.set_gpu_profiler(Some(Box::new(Timing(recorded.clone())))).unwrap();
    let mut samples = Vec::new();

    for frame in 0..12 {
        let scene = glyph_scene(0x435a_4b00 + frame, font, &ids, 10_000, 100, 10.0);
        window.update_scene(&scene).unwrap();
        let command = gpu.queue().commandBuffer().unwrap();
        window.encode(&command, &target, FrameParameters::default()).unwrap();
        command.commit();
        command.waitUntilCompleted();
        assert_eq!(command.status(), MTLCommandBufferStatus::Completed, "{:?}", command.error());
        let (_, _, feedback) = window.completed_spatial().unwrap();
        assert_eq!(feedback.glyph_miss_count, ids.len() as u32);
        assert_eq!(feedback.visible_alpha_count, 10_000);
        samples.push(recorded.lock().unwrap().take().expect("hardware glyph prepare sample"));
    }

    samples.sort_unstable();
    let median_ns = samples[samples.len() / 2];
    eprintln!("10,000 CJK characters, {} distinct outlines, cold GPU glyph generation P50 {:.3} ms", ids.len(), median_ns as f64 / 1e6);
    assert!((1..500_000).contains(&median_ns), "GPU atlas preparation must take less than 0.5 ms, got {median_ns} ns");
}

#[test]
fn windows_share_atlas_reads_and_misses_on_the_same_queue() {
    use objc2_metal::*;
    use octara_render_metal::FrameParameters;

    let _device = DEVICE_TEST.lock().unwrap();
    let Some(gpu) = gpu() else { return };
    let font = octara_fonts::cjk::REGULAR;
    let ids = cjk_ids(font, 8);
    let scene = glyph_scene(0x4445_5643, font, &ids, 8, 8, 14.0);
    let mut first = WindowGpuState::new(gpu.clone()).unwrap();
    let mut second = WindowGpuState::new(gpu.clone()).unwrap();
    first.update_scene(&scene).unwrap();
    second.update_scene(&scene).unwrap();
    let descriptor = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(MTLPixelFormat::RGBA8Unorm, 112, 16, false)
    };
    descriptor.setStorageMode(MTLStorageMode::Private);
    descriptor.setUsage(MTLTextureUsage::RenderTarget);
    let targets = std::array::from_fn::<_, 2, _>(|_| gpu.device().newTextureWithDescriptor(&descriptor).unwrap());

    let submit = |window: &mut WindowGpuState, target: &objc2::runtime::ProtocolObject<dyn MTLTexture>| {
        let command = gpu.queue().commandBuffer().unwrap();
        window.encode(&command, target, FrameParameters::default()).unwrap();
        command.commit();
        command
    };
    let initial = submit(&mut first, &targets[0]);
    let cached = submit(&mut second, &targets[1]);
    cached.waitUntilCompleted();
    assert_eq!(initial.status(), MTLCommandBufferStatus::Completed);
    assert_eq!(cached.status(), MTLCommandBufferStatus::Completed);
    assert_eq!(first.completed_spatial().unwrap().2.glyph_miss_count, 8);
    assert_eq!(second.completed_spatial().unwrap().2.glyph_miss_count, 0);
}

#[cfg(target_os = "macos")]
#[test]
fn embedded_color_glyph_uses_the_shared_gpu_image_table() {
    let _device = DEVICE_TEST.lock().unwrap();
    let Some(gpu) = gpu() else { return };
    let data = Arc::<[u8]>::from(std::fs::read("/System/Library/Fonts/Apple Color Emoji.ttc").unwrap());
    let glyph = FontRef::from_index(&data, 0).unwrap().charmap().map('😀').unwrap().to_u32();
    let mut scene = GpuScene::default();
    scene.fonts.push(FontFace { id: FontId(0x454d_4f4a), data: data.into(), index: 0 }.into());
    let payload = GlyphPayload { rect: [4.0, 34.0, 34.0, 64.0], color: 0xff00_0000, font_id: 0, glyph_id: glyph, font_size: 30.0 };
    scene.alloc_page(0, u32::MAX, [0.0, 0.0, 44.0, 44.0], &[(PrimHeader::new(PrimKind::GlyphPrim, 0, 0, 0), payload.into())]).unwrap();
    let frame = capture(gpu, &scene, 44, 44, 1.0, 0.0).unwrap();
    assert_eq!(frame.feedback.visible_alpha_count, 1);
    assert_eq!(frame.feedback.glyph_miss_count, 0);
    assert!(
        frame.rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 240 && pixel[0] > 200 && pixel[2] < 100),
        "embedded emoji must retain its source colors"
    );
}

#[test]
fn visible_glyphs_beyond_the_atlas_budget_keep_analytic_coverage() {
    let _device = DEVICE_TEST.lock().unwrap();
    let Some(gpu) = gpu() else { return };
    const COLUMNS: usize = 64;
    const CELL: usize = 14;
    const COUNT: usize = 3700;
    let font = octara_fonts::cjk::REGULAR;
    let ids = cjk_ids(font, COUNT);
    let mut scene = GpuScene::default();
    scene.fonts.push(FontFace { id: FontId(0x4f56_4552), data: font.into(), index: 0 }.into());
    let primitives: Vec<_> = ids
        .into_iter()
        .enumerate()
        .map(|(index, glyph_id)| {
            let x = (index % COLUMNS * CELL + 2) as f32;
            let y = (index / COLUMNS * CELL + 12) as f32;
            let glyph = GlyphPayload { rect: [x, y, x + 10.0, y + 10.0], color: 0xffff_ffff, font_id: 0, glyph_id, font_size: 10.0 };
            (PrimHeader::new(PrimKind::GlyphPrim, 0, 0, 0), glyph.into())
        })
        .collect();
    let width = COLUMNS * CELL;
    let height = COUNT.div_ceil(COLUMNS) * CELL;
    for page in primitives.chunks(PRIMS_PER_PAGE) {
        scene.alloc_page(0, u32::MAX, [0.0, 0.0, width as f32, height as f32], page).unwrap();
    }

    let frame = capture(gpu, &scene, width as u32, height as u32, 1.0, 0.0).unwrap();
    assert_eq!(frame.feedback.visible_alpha_count, COUNT as u32);
    assert!(frame.feedback.glyph_miss_count < COUNT as u32, "some glyphs must exceed the physical atlas");
    let pixels = frame.rgba.as_chunks::<4>().0;
    for index in 0..COUNT {
        let x = index % COLUMNS * CELL;
        let y = index / COLUMNS * CELL;
        assert!(
            (y..y + CELL).any(|row| pixels[row * width + x..row * width + x + CELL].iter().any(|pixel| pixel[3] > 30)),
            "visible glyph {index} lost its coverage at atlas capacity"
        );
    }
}
