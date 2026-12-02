#![cfg(any(target_os = "macos", target_os = "ios"))]

use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use octara_render::{
    abi::{PrimHeader, PrimKind, SolidPayload},
    pages::{GpuScene, PageError},
};
use octara_render_metal::{FrameParameters, GpuContext, WindowGpuState};
use std::{
    ptr::NonNull,
    time::{Duration, Instant},
};

#[test]
fn small_window_uses_one_mapped_segment_and_patches_it_after_retirement() {
    objc2::rc::autoreleasepool(|_| {
        let context = match GpuContext::system_default() {
            Ok(context) => context,
            Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return,
            Err(error) => panic!("{error}"),
        };
        let mut window = WindowGpuState::new(context.clone()).unwrap();
        let idle = window.resident_bytes();
        assert!(idle < 1_500_000, "Idle window uses {idle} Metal resident bytes");
        assert_eq!(window.effect_heap_bytes(), 0);
        let mut scene = GpuScene::with_segment_allocator(context.page_allocator());
        let bounds = [0.0, 0.0, 16.0, 16.0];
        let before = [255, 0, 0, 255];
        let after = [0, 0, 255, 255];
        let primitive = SolidPayload { rect: bounds, color: u32::from_le_bytes(before), ..SolidPayload::default() };
        let page = scene.alloc_page(0, u32::MAX, bounds, &[(PrimHeader::new(PrimKind::SolidOpaque, 0, 0, 0), primitive.into())]).unwrap();
        let segment = scene.segment(0).unwrap();
        assert_eq!(segment.storage().byte_len(), 48 * 1024);
        let address = segment.storage().as_ptr().addr();
        assert_eq!(address.get() % (16 * 1024), 0);
        window.update_scene(&scene).unwrap();

        let descriptor = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(MTLPixelFormat::RGBA8Unorm_sRGB, 16, 16, false)
        };
        descriptor.setUsage(MTLTextureUsage::RenderTarget);
        descriptor.setStorageMode(MTLStorageMode::Shared);
        let target = context.device().newTextureWithDescriptor(&descriptor).unwrap();
        let finish = |command: &ProtocolObject<dyn MTLCommandBuffer>, expected: [u8; 4]| {
            command.commit();
            command.waitUntilCompleted();
            assert_eq!(command.status(), MTLCommandBufferStatus::Completed, "{:?}", command.error());
            let mut pixel = [0; 4];
            let region = MTLRegion { origin: MTLOrigin { x: 8, y: 8, z: 0 }, size: MTLSize { width: 1, height: 1, depth: 1 } };
            // This shared color attachment has retired and the destination holds one RGBA texel.
            unsafe { target.getBytes_bytesPerRow_fromRegion_mipmapLevel(NonNull::from(&mut pixel).cast(), 4, region, 0) };
            assert_eq!(pixel, expected);
        };
        let command = context.queue().commandBuffer().unwrap();
        window.encode(&command, &target, FrameParameters::default()).unwrap();
        assert_eq!(scene.patch_color(page, 0, u32::from_le_bytes(after)), Err(PageError::ReadersActive));
        finish(&command, before);
        assert!(window.ready_for_frame());
        let active = window.resident_bytes();
        assert!(active < 1_500_000, "Small window uses {active} Metal resident bytes");

        scene.patch_color(page, 0, u32::from_le_bytes(after)).unwrap();
        assert_eq!(scene.segment(0).unwrap().storage().as_ptr().addr(), address);
        let command = context.queue().commandBuffer().unwrap();
        // No renderer scene update occurs between the direct write and this encode.
        window.encode(&command, &target, FrameParameters::default()).unwrap();
        finish(&command, after);
        assert!(window.ready_for_frame());
        assert_eq!(window.resident_bytes(), active);
        assert_eq!(window.effect_heap_bytes(), 0);
        let mut patch_times = [Duration::ZERO; 256];
        for (index, elapsed) in patch_times.iter_mut().enumerate() {
            let color = u32::from_le_bytes(if index % 2 == 0 { before } else { after });
            let start = Instant::now();
            scene.patch_color(page, 0, color).unwrap();
            *elapsed = start.elapsed();
        }
        patch_times.sort_unstable();
        let patch_p99 = patch_times[(99 * patch_times.len()) / 100];
        assert!(patch_p99 < Duration::from_micros(5), "Mapped color patch P99 is {patch_p99:?}");
        eprintln!("Metal color patch P99: {patch_p99:?}");
        eprintln!("Metal window residency measured {idle} B idle and {active} B with one active scene page");
    });
}
