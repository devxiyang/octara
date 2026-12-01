//! Compare Metal optimization policies on the same physical device.

#![cfg(any(target_os = "macos", all(target_os = "ios", target_abi = "sim")))]

#[path = "../../octara-render/tests/support/optimizations.rs"]
mod fixture;

use objc2::{rc::autoreleasepool, runtime::ProtocolObject};
use objc2_metal::*;
use octara_model::capture::PaintSample;
use octara_render::{OutputColor, RenderOptFlags};
use octara_render_metal::{MetalRenderer, MetalSurfaceId, MetalSurfaceTarget};
use std::{ptr::NonNull, time::Duration};

#[test]
fn optimized_frames_match_the_metal_baseline() {
    autoreleasepool(|_| {
        let Some(device) = MTLCreateSystemDefaultDevice() else {
            assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a Metal device is required");
            return;
        };
        let queue = device.newCommandQueue().expect("Metal oracle command queue");
        let capture = |renderer: &mut MetalRenderer, sequence: &fixture::Sequence, flags| {
            let id = MetalSurfaceId::default();
            sequence
                .frames
                .iter()
                .enumerate()
                .map(|(revision, list)| {
                    let width = (list.size.width * sequence.scale).ceil() as usize;
                    let height = (list.size.height * sequence.scale).ceil() as usize;
                    let target = texture(&device, width, height);
                    let command = queue.commandBuffer().expect("Metal oracle frame command");
                    let sample = PaintSample { revision: revision as u64 + 1, sampled_at: Duration::ZERO };
                    let output = MetalSurfaceTarget { id: &id, texture: &target, color: OutputColor::SrgbStraight };
                    let frame = renderer.encode_surface(&command, output, list, sequence.scale, Some(sample)).expect("Metal oracle frame");
                    sequence.check_profile(revision, flags, &frame.profile);
                    command.commit();
                    command.waitUntilCompleted();
                    assert_eq!(command.status(), MTLCommandBufferStatus::Completed, "{:?}", command.error());
                    renderer.accept_presentation(frame.presentation);
                    rgba(&target, width, height)
                })
                .collect::<Vec<_>>()
        };
        let mut baseline = MetalRenderer::with_optimizations(device.clone(), RenderOptFlags::NONE).expect("Metal baseline");
        let sequences = fixture::sequences();
        let reference = sequences.each_ref().map(|sequence| capture(&mut baseline, sequence, RenderOptFlags::NONE));
        for flags in RenderOptFlags::ALL.iter().chain(std::iter::once(RenderOptFlags::ALL)) {
            let mut renderer = MetalRenderer::with_optimizations(device.clone(), flags).expect("Metal candidate");
            for (sequence, reference) in sequences.iter().zip(&reference) {
                fixture::compare(sequence, reference, &capture(&mut renderer, sequence, flags), flags);
            }
        }
    });
}

fn texture(device: &ProtocolObject<dyn MTLDevice>, width: usize, height: usize) -> objc2::rc::Retained<ProtocolObject<dyn MTLTexture>> {
    // SAFETY: The oracle fixtures use valid extents and a renderable pixel format.
    let descriptor = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(MTLPixelFormat::RGBA8Unorm, width, height, false)
    };
    descriptor.setStorageMode(MTLStorageMode::Shared);
    descriptor.setUsage(MTLTextureUsage::RenderTarget);
    device.newTextureWithDescriptor(&descriptor).expect("Metal oracle texture")
}

fn rgba(texture: &ProtocolObject<dyn MTLTexture>, width: usize, height: usize) -> Vec<u8> {
    let mut pixels = vec![0; width * height * 4];
    let region = MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width, height, depth: 1 } };
    // SAFETY: The rendering commands are complete and pixels holds the given extent.
    unsafe { texture.getBytes_bytesPerRow_fromRegion_mipmapLevel(NonNull::from(pixels.as_mut_slice()).cast(), width * 4, region, 0) };
    pixels
}
