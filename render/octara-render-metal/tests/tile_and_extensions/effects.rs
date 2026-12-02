use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use octara_render::{abi::*, pages::GpuScene};
use octara_render_metal::{FrameParameters, GpuContext, Readback, WindowGpuState, capture};
use std::sync::Arc;

fn context() -> Option<Arc<GpuContext>> {
    match GpuContext::system_default() {
        Ok(context) => Some(context),
        Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => None,
        Err(error) => panic!("{error}"),
    }
}

fn pixel(image: &Readback, x: usize, y: usize) -> [u8; 4] {
    let index = (y * image.width as usize + x) * 4;
    image.rgba[index..index + 4].try_into().unwrap()
}

fn solid(rect: [f32; 4], rgba: [u8; 4]) -> (PrimHeader, PrimPayload) {
    (
        PrimHeader::new(PrimKind::SolidOpaque, 0, 0, 0),
        SolidPayload { rect, color: u32::from_le_bytes(rgba), ..SolidPayload::default() }.into(),
    )
}

fn effect(rect: [f32; 4], radius: f32, tint: [u8; 4], operation: u32, flags: u32) -> (PrimHeader, PrimPayload) {
    (
        PrimHeader::new(PrimKind::BackdropEffect, 0, 0, 0),
        BackdropPayload { rect, color: u32::from_le_bytes(tint), radius: pack_half2([radius, 0.0]), operation, flags }.into(),
    )
}

#[test]
fn pointwise_tint_and_multiply_read_the_framebuffer_in_one_pass() {
    objc2::rc::autoreleasepool(|_| {
        let Some(context) = context() else { return };
        let viewport = [0.0, 0.0, 80.0, 32.0];
        let mut scene = GpuScene::new();
        scene.backdrop_parameters.push(BackdropParameters { radii: pack_half4([5.0; 4]), ..BackdropParameters::default() });
        scene
            .alloc_page(
                0,
                0,
                viewport,
                &[
                    solid(viewport, [200, 80, 0, 255]),
                    effect([2.0, 4.0, 22.0, 28.0], 0.0, [255, 255, 255, 128], 0, 1),
                    effect([24.0, 4.0, 44.0, 28.0], 0.0, [0, 255, 128, 255], 1, 0),
                    solid([30.0, 13.0, 34.0, 19.0], [0, 0, 255, 255]),
                    effect([46.0, 4.0, 60.0, 28.0], 0.0, [0, 0, 0, 255], 2, 0),
                    effect([62.0, 4.0, 76.0, 28.0], 0.0, [128, 128, 255, 255], 3, 0),
                ],
            )
            .unwrap();
        let output = capture(context, &scene, 80, 32, 1.0, 0.0).unwrap();
        assert_eq!(output.frame.render_executions, 2);
        let [red, green, blue, alpha] = pixel(&output, 12, 12);
        assert!(red > 225 && green > 180 && blue > 180 && alpha == 255, "{red} {green} {blue} {alpha}");
        assert_eq!(pixel(&output, 2, 4), [200, 80, 0, 255]);
        assert_eq!(pixel(&output, 39, 13), [0, 80, 0, 255]);
        assert_eq!(pixel(&output, 31, 14), [0, 0, 255, 255]);
        let [overlay, green, blue, alpha] = pixel(&output, 52, 14);
        assert!((100..=121).contains(&overlay) && green == 0 && blue == 0 && alpha == 255);
        let [red, green, blue, alpha] = pixel(&output, 68, 14);
        assert!(red > 210 && green > 80 && blue == 0 && alpha == 255);
    });
}

#[test]
fn tile_blur_processes_the_painter_prefix_before_later_opaque_draws() {
    objc2::rc::autoreleasepool(|_| {
        let Some(context) = context() else { return };
        let viewport = [0.0, 0.0, 64.0, 32.0];
        let mut scene = GpuScene::new();
        scene
            .alloc_page(
                0,
                0,
                viewport,
                &[
                    solid(viewport, [0, 0, 0, 255]),
                    solid([14.0, 0.0, 18.0, 32.0], [255, 255, 255, 255]),
                    effect([5.0, 4.0, 28.0, 28.0], 5.0, [0; 4], 0, 0),
                    solid([20.0, 0.0, 22.0, 32.0], [255, 0, 0, 255]),
                    (
                        PrimHeader::new(PrimKind::NativeCutout, 0, 0, 0),
                        CutoutPayload { rect: [38.0, 4.0, 44.0, 28.0], radii: pack_half4([2.0; 4]), ..CutoutPayload::default() }.into(),
                    ),
                ],
            )
            .unwrap();
        let image = capture(context, &scene, 64, 32, 1.0, 0.0).unwrap();
        assert_eq!(image.frame.render_executions, 3);
        let blurred = pixel(&image, 18, 12);
        assert!(blurred[0] > 25 && blurred[0] < 230 && blurred[0] == blurred[1] && blurred[1] == blurred[2], "{blurred:?}");
        assert_eq!(pixel(&image, 20, 12), [255, 0, 0, 255]);
        assert_eq!(pixel(&image, 18, 2), [0, 0, 0, 255]);
        assert_eq!(pixel(&image, 36, 12), [0, 0, 0, 255]);
        assert_eq!(pixel(&image, 40, 12), [0, 0, 0, 0]);
    });
}

#[test]
fn large_blur_uses_a_lazy_heap_and_draws_again_after_purgeability_changes() {
    objc2::rc::autoreleasepool(|_| {
        let Some(context) = context() else { return };
        let viewport = [0.0, 0.0, 96.0, 64.0];
        let mut window = WindowGpuState::new(context.clone()).unwrap();
        let mut scene = GpuScene::new();
        scene.alloc_page(0, 0, viewport, &[solid(viewport, [0, 0, 0, 255]), effect(viewport, 8.0, [0; 4], 0, 0)]).unwrap();
        window.update_scene(&scene).unwrap();
        assert_eq!(window.effect_heap_bytes(), 0);
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(MTLPixelFormat::RGBA8Unorm_sRGB, 96, 64, false)
        };
        desc.setStorageMode(MTLStorageMode::Private);
        desc.setUsage(MTLTextureUsage::RenderTarget);
        let target = context.device().newTextureWithDescriptor(&desc).unwrap();
        assert!(draw(&context, &mut window, &target).as_chunks::<4>().0.iter().all(|&pixel| pixel == [0, 0, 0, 255]));
        assert_eq!(window.effect_heap_bytes(), 0);
        let backdrop = effect([7.0, 3.0, 91.0, 61.0], 30.0, [0; 4], 0, 0);
        scene
            .alloc_page(
                0,
                0,
                viewport,
                &[solid([45.0, 0.0, 51.0, 64.0], [255, 255, 255, 255]), backdrop, effect([25.0, 4.0, 82.0, 60.0], 18.0, [0; 4], 0, 0)],
            )
            .unwrap();
        window.update_scene(&scene).unwrap();
        assert_eq!(window.effect_heap_bytes(), 0);
        let original = draw(&context, &mut window, &target);
        assert!(window.effect_heap_bytes() > 0);
        let sample = |pixels: &[u8], x: usize, y: usize| pixels[(96 * y + x) * 4];
        assert!(sample(&original, 35, 30) > 10);
        assert!(sample(&original, 47, 30) < 235);
        assert_eq!(sample(&original, 47, 2), 255);

        window.set_effect_visible(false);
        assert_eq!(window.effect_heap_state(), Some(MTLPurgeableState::Volatile));
        window.set_effect_visible(true);
        assert_eq!(draw(&context, &mut window, &target), original);
        assert_eq!(window.effect_heap_state(), Some(MTLPurgeableState::NonVolatile));

        window.set_effect_memory_pressure(true);
        assert_eq!(window.effect_heap_state(), Some(MTLPurgeableState::Volatile));
        window.set_effect_memory_pressure(false);
        assert_eq!(draw(&context, &mut window, &target), original);

        let pending = context.queue().commandBuffer().unwrap();
        window.encode(&pending, &target, FrameParameters::default()).unwrap();
        window.set_effect_visible(false);
        assert_eq!(window.effect_heap_state(), Some(MTLPurgeableState::NonVolatile));
        pending.commit();
        pending.waitUntilCompleted();
        assert_eq!(pending.status(), MTLCommandBufferStatus::Completed, "{:?}", pending.error());
        assert!(window.ready_for_frame());
        assert_eq!(window.effect_heap_state(), Some(MTLPurgeableState::Volatile));
    });
}

fn draw(context: &GpuContext, window: &mut WindowGpuState, texture: &ProtocolObject<dyn MTLTexture>) -> Vec<u8> {
    let command = context.queue().commandBuffer().unwrap();
    let width = texture.width();
    let height = texture.height();
    let stride = (width * 4).next_multiple_of(256);
    let bytes = stride * height;
    let buffer = context.device().newBufferWithLength_options(bytes, MTLResourceOptions::StorageModeShared).unwrap();
    window.encode(&command, texture, FrameParameters::default()).unwrap();
    let blit = command.blitCommandEncoder().unwrap();
    unsafe {
        blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
            texture,
            0,
            0,
            MTLOrigin { x: 0, y: 0, z: 0 },
            MTLSize { width, height, depth: 1 },
            &buffer,
            0,
            stride,
            bytes,
        );
    }
    blit.endEncoding();
    command.commit();
    command.waitUntilCompleted();
    assert_eq!(command.status(), MTLCommandBufferStatus::Completed, "{:?}", command.error());
    assert!(window.ready_for_frame());
    let rows = unsafe { std::slice::from_raw_parts(buffer.contents().cast::<u8>().as_ptr(), bytes) };
    rows.chunks_exact(stride).flat_map(|row| row[..width * 4].iter().copied()).collect()
}
