//! Required-device regression for non-uniform texture selection and blending order.

#![cfg(target_os = "macos")]

use objc2::rc::autoreleasepool;
use objc2_metal::*;
use octara_model::{
    geometry::{Rect, Size},
    identity::NodeId,
    image::Image,
    paint::{FrameScene, ImagePaint, Item, Part},
    theme::Color,
};
use octara_render::{CpuRenderer, OutputColor};
use octara_render_metal::MetalRenderer;
use std::ptr::NonNull;

#[test]
fn overlapping_atlas_arrays_use_one_draw_in_painter_order() {
    autoreleasepool(|_| {
        let Some(device) = MTLCreateSystemDefaultDevice() else {
            assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a Metal device is required");
            return;
        };
        let queue = device.newCommandQueue().expect("Metal queue");
        let mut renderer = MetalRenderer::new(device.clone()).expect("Metal renderer");
        let target_size = Size::new(16.0, 8.0);
        let rect = Rect::new(1.0, 1.0, 14.0, 6.0);
        // Wider than a packed atlas page, so each image owns a different array.
        let images = [[255, 0, 0, 170], [0, 255, 0, 180], [0, 0, 255, 192], [255, 128, 0, 160]];
        let parts = images.map(|rgba| {
            Part::item(Item::Image(ImagePaint {
                source: NodeId::default(),
                rect,
                image: Image::rgba(2049, 3, rgba.repeat(2049 * 3)).sample(),
                bounds: rect,
                radius: [0.0; 4],
                opacity: 1.0,
            }))
        });
        let list = FrameScene::new(target_size, Color::BLACK, parts.into());
        let expected = CpuRenderer::new().render(&list, 1.0);

        // SAFETY: The texture is a nonempty single-level offscreen target.
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(MTLPixelFormat::RGBA8Unorm, 16, 8, false)
        };
        desc.setStorageMode(MTLStorageMode::Shared);
        desc.setUsage(MTLTextureUsage::RenderTarget);
        let target = device.newTextureWithDescriptor(&desc).expect("readable Metal target");
        for _ in 0..3 {
            let command = queue.commandBuffer().expect("Metal command");
            let frame = renderer.encode(&command, &target, &list, 1.0, OutputColor::SrgbStraight, None).expect("indexed Metal draws");
            command.commit();
            command.waitUntilCompleted();
            assert_eq!(command.status(), MTLCommandBufferStatus::Completed, "{:?}", command.error());
            assert_eq!(frame.profile.draw_batches, 1);
            let mut actual = [0_u8; 16 * 8 * 4];
            let region = MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: 16, height: 8, depth: 1 } };
            // SAFETY: The render completed and the destination covers all requested rows.
            unsafe { target.getBytes_bytesPerRow_fromRegion_mipmapLevel(NonNull::from(&mut actual).cast(), 64, region, 0) };
            let delta = actual.iter().zip(expected.rgba()).map(|(&actual, &expected)| actual.abs_diff(expected)).max().unwrap();
            assert!(delta <= 2, "indexed Metal blend differed from the reference by {delta}");
        }
    });
}
