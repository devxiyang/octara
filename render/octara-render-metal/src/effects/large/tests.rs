use super::*;
use crate::{GpuContext, target};

#[test]
fn an_evicted_metal_heap_restores_without_recreating_its_allocations() {
    objc2::rc::autoreleasepool(|_| {
        let context = match GpuContext::system_default() {
            Ok(context) => context,
            Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return,
            Err(error) => panic!("{error}"),
        };
        let device = context.device();
        let template =
            target::texture(device, MTLPixelFormat::RGBA16Float, 64, 64, MTLStorageMode::Private, MTLTextureUsage::RenderTarget).unwrap();
        let mut residency = Residency::new(device, None, "Metal blur heap eviction test").unwrap();
        let mut blur = LargeBlur::default();
        assert_eq!(blur.bytes(), 0);
        blur.prepare(device, &mut residency, &template).unwrap();
        let allocation = NonNull::from(&**blur.target());
        let bytes = blur.bytes();
        assert_eq!(draw(&context, &residency, &blur), [0x3400, 0x3800, 0x3a00, 0x3c00]);

        blur.make_volatile(&mut residency);
        assert_eq!(blur.state(), Some(MTLPurgeableState::Volatile));
        blur.memory.as_ref().unwrap().heap.setPurgeableState(MTLPurgeableState::Empty);
        assert_eq!(blur.state(), Some(MTLPurgeableState::Empty));

        blur.prepare(device, &mut residency, &template).unwrap();
        assert_eq!(blur.state(), Some(MTLPurgeableState::NonVolatile));
        assert_eq!(blur.bytes(), bytes);
        assert_eq!(NonNull::from(&**blur.target()), allocation);
        assert_eq!(draw(&context, &residency, &blur), [0x3400, 0x3800, 0x3a00, 0x3c00]);
    });
}

fn draw(context: &GpuContext, residency: &Residency, blur: &LargeBlur) -> [u16; 4] {
    let command = context.queue().commandBuffer().unwrap();
    residency.attach(&command);
    let descriptor = target::pass_descriptor(blur.target(), None, MTLLoadAction::Clear, [0.25, 0.5, 0.75, 1.0]);
    let pass = target::begin_configured_pass(&command, &descriptor).unwrap();
    blur.end_prefix(&pass, None, false);
    let output = blur.filter(&command, &context.kawase, 24.0).unwrap();
    let pixels = target::shared_buffer(context.device(), 8192).unwrap();
    let blit = command.blitCommandEncoder().unwrap();
    blit.waitForFence(blur.fence());
    unsafe {
        blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
            &output,
            0,
            0,
            MTLOrigin { x: 0, y: 0, z: 0 },
            MTLSize { width: 32, height: 32, depth: 1 },
            &pixels,
            0,
            256,
            8192,
        );
    }
    blit.endEncoding();
    command.commit();
    command.waitUntilCompleted();
    assert_eq!(command.status(), MTLCommandBufferStatus::Completed, "{:?}", command.error());
    unsafe { pixels.contents().cast::<[u16; 4]>().as_ptr().read() }
}
