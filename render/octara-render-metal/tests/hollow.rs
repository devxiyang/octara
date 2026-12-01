//! Native mesh and instanced rendering must agree byte for byte.

#![cfg(any(target_os = "macos", all(target_os = "ios", target_abi = "sim")))]

#[path = "../../octara-render/tests/support/hollow.rs"]
mod fixture;

use objc2::rc::autoreleasepool;
use objc2_metal::*;
use octara_render::OutputColor;
use octara_render_metal::MetalRenderer;
use std::ptr::NonNull;

#[test]
fn hollow_mesh_matches_instancing() {
    autoreleasepool(|_| {
        let Some(device) = MTLCreateSystemDefaultDevice() else {
            assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a Metal device is required");
            return;
        };
        let enabled =
            !cfg!(target_abi = "sim") && device.supportsFamily(MTLGPUFamily::Apple7) && std::env::var_os("OCTARA_DISABLE_MESH").is_none();
        let queue = device.newCommandQueue().unwrap();
        let mut renderer = MetalRenderer::new(device.clone()).unwrap();
        let mut rendered = Vec::new();
        for scene in fixture::scenes() {
            for scale in [1.0, 1.25] {
                let width = (scene.size.width * scale).ceil() as usize;
                let height = (scene.size.height * scale).ceil() as usize;
                let desc = unsafe {
                    MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                        MTLPixelFormat::RGBA8Unorm,
                        width,
                        height,
                        false,
                    )
                };
                desc.setStorageMode(MTLStorageMode::Shared);
                desc.setUsage(MTLTextureUsage::RenderTarget);
                let texture = device.newTextureWithDescriptor(&desc).unwrap();
                let command = queue.commandBuffer().unwrap();
                let encoded = renderer.encode(&command, &texture, &scene, scale, OutputColor::SrgbStraight, None).unwrap();
                assert_eq!(encoded.profile.mesh_batches, u32::from(enabled), "expected the hollow mesh pipeline to execute");
                command.commit();
                command.waitUntilCompleted();
                assert_eq!(command.status(), MTLCommandBufferStatus::Completed, "{:?}", command.error());
                let mut bytes = vec![0; width * height * 4];
                let region = MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width, height, depth: 1 } };
                // The completed render initialized this exact pixel range.
                unsafe {
                    texture.getBytes_bytesPerRow_fromRegion_mipmapLevel(NonNull::from(bytes.as_mut_slice()).cast(), width * 4, region, 0);
                }
                rendered.extend(bytes);
            }
        }
        fixture::compare_to_instancing(&rendered);
    });
}
