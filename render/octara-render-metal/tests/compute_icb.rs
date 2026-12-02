#![cfg(any(target_os = "macos", target_os = "ios"))]

use objc2_metal::*;
use octara_render::{abi::*, pages::GpuScene};
use octara_render_metal::{FrameParameters, GpuContext, WindowGpuState, capture};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    sync::Arc,
    time::Duration,
};

struct CountingAllocator;

thread_local! {
    static ALLOCATIONS: Cell<Option<u32>> = const { Cell::new(None) };
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.with(|count| count.set(count.get().map(|count| count + 1)));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
    }
}

fn context() -> Option<Arc<GpuContext>> {
    match GpuContext::system_default() {
        Ok(context) => Some(context),
        Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => None,
        Err(error) => panic!("{error}"),
    }
}

fn solid(rect: [f32; 4], color: [u8; 4], hit: u32) -> (PrimHeader, PrimPayload) {
    (
        PrimHeader::new(PrimKind::SolidOpaque, 0, 0, hit),
        SolidPayload { rect, color: u32::from_le_bytes(color), ..Default::default() }.into(),
    )
}

fn quad(rect: [f32; 4], color: [u8; 4], hit: u32) -> (PrimHeader, PrimPayload) {
    (PrimHeader::new(PrimKind::RoundedQuad, 0, 0, hit), QuadPayload { rect, color: u32::from_le_bytes(color), ..Default::default() }.into())
}

fn shadow(rect: [f32; 4], color: [u8; 4], hit: u32) -> (PrimHeader, PrimPayload) {
    (
        PrimHeader::new(PrimKind::AnalyticShadow, 0, 0, hit),
        ShadowPayload { rect, color: u32::from_le_bytes(color), ..Default::default() }.into(),
    )
}

fn append(scene: &mut GpuScene, bounds: [f32; 4], primitives: &[(PrimHeader, PrimPayload)]) {
    for page in primitives.chunks(PRIMS_PER_PAGE) {
        scene.alloc_page(0, u32::MAX, bounds, page).unwrap();
    }
}

#[test]
fn twenty_thousand_overlapping_primitives_preserve_order_and_picking() {
    objc2::rc::autoreleasepool(|_| {
        let Some(context) = context() else { return };
        let bounds = [0.0, 0.0, 8.0, 8.0];
        let mut scene = GpuScene::new();
        scene.flags = SCENE_PICKING;
        let mut primitives = (0..19_996)
            .map(|index| match index % 3 {
                0 => solid(bounds, [200, 100, 25, 255], index),
                1 => quad(bounds, [125, 70, 30, 128], index),
                _ => shadow(bounds, [200, 125, 30, 128], index),
            })
            .collect::<Vec<_>>();
        primitives.extend([
            solid(bounds, [0, 0, 0, 255], 19_996),
            quad(bounds, [255, 0, 0, 128], 19_997),
            shadow(bounds, [0, 0, 255, 128], 19_998),
            quad(bounds, [0, 255, 0, 64], 19_999),
        ]);
        append(&mut scene, bounds, &primitives);
        let pixels = capture(context, &scene, 8, 8, 1.0, 0.0).unwrap();
        assert_eq!(pixels.frame.render_executions, 2);
        assert_eq!(pixels.feedback.scene_primitive_count, 20_000);
        assert!(pixels.feedback.indirect_draw_count > 1_000);
        assert_eq!(pixels.feedback.picked_node_packed & 0x000f_ffff, 19_999);
        assert_eq!(pixels.feedback.visible_alpha_count + pixels.feedback.visible_opaque_count, 20_000);
        let actual = &pixels.rgba[(4 * 8 + 4) * 4..][..4];
        let srgb = |linear: f64| ((1.055 * linear.powf(1.0 / 2.4) - 0.055) * 255.0).round() as u8;
        let red = 128.0 / 255.0;
        let blue = 128.0 / 255.0;
        let green = 64.0 / 255.0;
        let expected = [srgb(red * (1.0 - blue) * (1.0 - green)), srgb(green), srgb(blue * (1.0 - green)), 255];
        assert!(actual.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 2), "Color {actual:?}, expected {expected:?}");
    });
}

#[test]
fn invisible_pages_do_not_split_identical_alpha_commands() {
    objc2::rc::autoreleasepool(|_| {
        let Some(context) = context() else { return };
        let first = [0.0, 0.0, 8.0, 8.0];
        let offscreen = [10.0, 0.0, 18.0, 8.0];
        let mut scene = GpuScene::new();
        for rect in [first, offscreen, first] {
            append(&mut scene, rect, &[quad(rect, [40, 120, 255, 128], 1); PRIMS_PER_PAGE]);
        }
        let result = capture(context, &scene, 8, 8, 1.0, 0.0).unwrap();
        assert_eq!(result.feedback.visible_alpha_count, 128);
        assert_eq!(result.feedback.scene_primitive_count, 192);
        assert_eq!(result.feedback.indirect_draw_count, 1);
    });
}

#[test]
fn rounded_clip_uses_packed_corner_varyings() {
    objc2::rc::autoreleasepool(|_| {
        let Some(context) = context() else { return };
        let bounds = [0.0, 0.0, 32.0, 32.0];
        let mut scene = GpuScene::new();
        scene.spatial_nodes.push(SpatialNode {
            parent: NO_SPATIAL_NODE,
            flags: SPATIAL_HAS_CLIP | SPATIAL_ROUNDED_CLIP,
            track_offset_id: NO_TRACK,
            track_opacity_id: NO_TRACK,
            local_clip: bounds,
            extra_id: 0,
            ..SpatialNode::default()
        });
        scene.spatial_extras.push(SpatialExtra { clip_radii: pack_half4([10.0, 4.0, 8.0, 2.0]), ..SpatialExtra::default() });
        append(&mut scene, bounds, &[quad(bounds, [200, 120, 40, 255], 1)]);
        let result = capture(context, &scene, 32, 32, 1.0, 0.0).unwrap();
        let alpha = |x: usize, y: usize| result.rgba[(y * 32 + x) * 4 + 3];
        assert_eq!(alpha(0, 0), 0);
        assert_eq!(alpha(5, 5), 255);
        assert_eq!(alpha(0, 16), 255);
        assert_eq!(alpha(16, 0), 255);
        assert_eq!(alpha(31, 31), 0);
        assert!(alpha(2, 2) < alpha(4, 4));
    });
}

#[test]
fn warm_cpu_encoding_has_constant_cost_and_zero_allocations() {
    objc2::rc::autoreleasepool(|_| {
        let Some(context) = context() else { return };
        // objc2 verifies message encodings in debug builds and may allocate while
        // parsing them. The allocation gate measures the optimized renderer.
        let bench = std::env::var_os("OCTARA_BENCH_GPU").is_some() && !cfg!(debug_assertions);
        let measurements = [1_000, 20_000].map(|count| {
            let target_desc = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    MTLPixelFormat::RGBA8Unorm_sRGB,
                    512,
                    512,
                    false,
                )
            };
            target_desc.setUsage(MTLTextureUsage::RenderTarget);
            let target = context.device().newTextureWithDescriptor(&target_desc).unwrap();
            let mut scene = GpuScene::with_segment_allocator(context.page_allocator());
            let primitives = (0..count)
                .map(|index| {
                    let x = ((index % 128) * 4) as f32;
                    let y = ((index / 128) % 128 * 4) as f32;
                    let rect = [x, y, x + 4.0, y + 4.0];
                    if index % 4 == 0 { quad(rect, [60, 80, 100, 128], index) } else { solid(rect, [60, 80, 100, 255], index) }
                })
                .collect::<Vec<_>>();
            append(&mut scene, [0.0, 0.0, 512.0, 512.0], &primitives);
            let mut window = WindowGpuState::new(context.clone()).unwrap();
            window.update_scene(&scene).unwrap();
            let mut timings = Vec::new();
            let mut gpu_times = Vec::new();
            let warmup = if bench { 20 } else { 2 };
            let frames = if bench { 180 } else { 2 };
            for frame in 0..warmup + frames {
                objc2::rc::autoreleasepool(|_| {
                    let command = context.queue().commandBuffer().unwrap();
                    if bench && frame >= warmup {
                        ALLOCATIONS.with(|count| count.set(Some(0)));
                    }
                    let stats = window.encode(&command, &target, FrameParameters::default()).unwrap();
                    assert_eq!(ALLOCATIONS.with(|count| count.replace(None)).unwrap_or(0), 0);
                    command.commit();
                    command.waitUntilCompleted();
                    assert_eq!(command.status(), MTLCommandBufferStatus::Completed);
                    if frame >= warmup {
                        timings.push(stats.encode);
                        gpu_times.push(Duration::from_secs_f64((command.GPUEndTime() - command.GPUStartTime()).max(0.0)));
                    }
                });
            }
            timings.sort_unstable();
            gpu_times.sort_unstable();
            let p50 = timings[timings.len() / 2];
            let gpu = gpu_times[gpu_times.len() / 2];
            if bench {
                eprintln!(
                    "{count} primitives: CPU encode P50 {:.3} ms, GPU P50 {:.3} ms",
                    p50.as_secs_f64() * 1e3,
                    gpu.as_secs_f64() * 1e3
                );
            }
            p50
        });
        if bench {
            assert!(measurements.into_iter().all(|value| value < Duration::from_micros(100)));
            assert!(measurements[1] <= measurements[0] + Duration::from_micros(20));
        }
    });
}
