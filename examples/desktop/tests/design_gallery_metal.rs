//! Smoke-test the Design Gallery on the native Metal renderer.

#![cfg(target_os = "macos")]

#[path = "../../tests/support/design_gallery.rs"]
mod fixture;

use objc2::rc::autoreleasepool;
use objc2_metal::{
    MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLOrigin, MTLPixelFormat,
    MTLRegion, MTLSize, MTLStorageMode, MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};
use octara::{PaintOutcome, prelude::*};
use octara_examples::design_gallery::{GalleryOptions, GalleryPage, GalleryTheme};
use octara_render::plan::OutputColor;
use octara_render_metal::MetalRenderer;
use std::ptr::NonNull;

#[test]
fn design_gallery_paints_themed_and_glass_frames_on_metal() {
    autoreleasepool(|_| {
        let Some(device) = MTLCreateSystemDefaultDevice() else {
            assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a Metal device is required");
            return;
        };
        let queue = device.newCommandQueue().unwrap();
        let mut renderer = MetalRenderer::new(device.clone()).unwrap();
        let options = [
            GalleryOptions { theme: GalleryTheme::Light, density: Density::Compact, ..Default::default() },
            GalleryOptions { theme: GalleryTheme::HighContrast, density: Density::Comfortable, ..Default::default() },
            GalleryOptions { theme: GalleryTheme::Dark, page: GalleryPage::Overlays, preview_glass: true, ..Default::default() },
        ];

        for option in options {
            let (draw, cpu) = fixture::reference(option);
            let width = cpu.width() as usize;
            let height = cpu.height() as usize;
            // The reference image dimensions fit the device's 2D texture limits.
            let descriptor = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    MTLPixelFormat::RGBA8Unorm,
                    width,
                    height,
                    false,
                )
            };
            descriptor.setStorageMode(MTLStorageMode::Shared);
            descriptor.setUsage(MTLTextureUsage::RenderTarget);
            let target = device.newTextureWithDescriptor(&descriptor).unwrap();
            let command = queue.commandBuffer().unwrap();
            let frame = renderer.encode(&command, &target, &draw, 1.0, OutputColor::SrgbStraight, None).unwrap();
            command.commit();
            command.waitUntilCompleted();
            assert_eq!(command.status(), MTLCommandBufferStatus::Completed, "{:?}", command.error());
            if option.preview_glass {
                assert!(frame.receipts.iter().any(|receipt| receipt.outcome == PaintOutcome::Rendered), "{:?}", frame.receipts);
            }

            let mut pixels = vec![0_u8; width * height * 4];
            let region = MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width, height, depth: 1 } };
            // The shared texture has completed rendering and pixels has four bytes for every texel in region.
            unsafe {
                target.getBytes_bytesPerRow_fromRegion_mipmapLevel(NonNull::new(pixels.as_mut_ptr().cast()).unwrap(), width * 4, region, 0);
            }
            let disagreement = pixels
                .as_chunks::<4>()
                .0
                .iter()
                .zip(cpu.rgba().as_chunks::<4>().0)
                .filter(|(metal, cpu)| metal.iter().zip(*cpu).any(|(metal, cpu)| metal.abs_diff(*cpu) > 8))
                .count();
            // Allow antialiasing and backdrop differences near drawn edges across the two renderers.
            assert!(disagreement * 20 < width * height, "{option:?}: {disagreement} pixels differ");
        }
    });
}
