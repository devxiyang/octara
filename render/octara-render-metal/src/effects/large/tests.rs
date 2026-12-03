use super::*;
use crate::{
    GpuContext, SubmitBackend, capture,
    submit::{Queue, RenderProfile, SubmitResult, metal3::Metal3Frame},
    target,
};
use octara_render::{
    abi::{BackdropPayload, CutoutPayload, PrimHeader, PrimKind, PrimPayload, SolidPayload, pack_half2, pack_half4},
    pages::GpuScene,
};
use std::{ptr::NonNull, sync::Arc};

fn context(backend: SubmitBackend) -> Option<Arc<GpuContext>> {
    match GpuContext::system_default_with_backend(backend) {
        Ok(context) => Some(context),
        Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => None,
        Err(error) => panic!("{error}"),
    }
}

#[test]
fn an_evicted_metal_heap_restores_without_recreating_its_allocations() {
    objc2::rc::autoreleasepool(|_| {
        let Some(context) = context(SubmitBackend::Metal3) else { return };
        let device = context.device();
        let template =
            target::texture(device, MTLPixelFormat::RGBA16Float, 64, 64, MTLStorageMode::Private, MTLTextureUsage::RenderTarget).unwrap();
        let mut residency = Residency::new(device, "Metal blur heap eviction test").unwrap();
        let mut blur = LargeBlur::default();
        assert_eq!(blur.bytes(), 0);
        blur.prepare(device, &mut residency, &template).unwrap();
        let allocation = NonNull::from(&**blur.target());
        let bytes = blur.bytes();
        assert_eq!(draw(&context, &residency, &mut blur), [0x3400, 0x3800, 0x3a00, 0x3c00]);

        blur.retire(&mut residency, true);
        assert_eq!(blur.state(), Some(MTLPurgeableState::Volatile));
        blur.memory.as_ref().unwrap().heap.setPurgeableState(MTLPurgeableState::Empty);
        assert_eq!(blur.state(), Some(MTLPurgeableState::Empty));

        blur.prepare(device, &mut residency, &template).unwrap();
        assert_eq!(blur.state(), Some(MTLPurgeableState::NonVolatile));
        assert_eq!(blur.bytes(), bytes);
        assert_eq!(NonNull::from(&**blur.target()), allocation);
        assert_eq!(draw(&context, &residency, &mut blur), [0x3400, 0x3800, 0x3a00, 0x3c00]);
    });
}

#[test]
fn mixed_optical_passes_are_bit_identical_on_both_submission_shells() {
    if !SubmitBackend::metal4_available() {
        return;
    }
    objc2::rc::autoreleasepool(|_| {
        let Some(metal3) = context(SubmitBackend::Metal3) else { return };
        let metal4 = context(SubmitBackend::Metal4).expect("Metal 4 on the same GPU");
        let viewport = [0.0, 0.0, 96.0, 64.0];
        let solid = |rect, rgba| {
            (
                PrimHeader::new(PrimKind::SolidOpaque, 0, 0, 0),
                PrimPayload::from(SolidPayload { rect, color: u32::from_le_bytes(rgba), ..SolidPayload::default() }),
            )
        };
        let effect = |rect, radius, tint| {
            (
                PrimHeader::new(PrimKind::BackdropEffect, 0, 0, 0),
                PrimPayload::from(BackdropPayload {
                    rect,
                    color: u32::from_le_bytes(tint),
                    radius: pack_half2([radius, 0.0]),
                    operation: 1,
                    flags: 0,
                }),
            )
        };
        let mut scene = GpuScene::new();
        scene
            .alloc_page(
                0,
                0,
                viewport,
                &[
                    solid(viewport, [30, 45, 65, 255]),
                    solid([26.0, 7.0, 34.0, 57.0], [255, 230, 180, 255]),
                    effect([21.0, 9.0, 49.0, 51.0], 0.0, [100, 180, 203, 150]),
                    effect([4.0, 5.0, 59.0, 58.0], 8.0, [16, 17, 18, 40]),
                    effect([17.0, 7.0, 88.0, 53.0], 30.0, [0; 4]),
                    (
                        PrimHeader::new(PrimKind::NativeCutout, 0, 0, 0),
                        CutoutPayload { rect: [90.0, 14.0, 96.0, 43.0], radii: pack_half4([2.0; 4]), ..CutoutPayload::default() }.into(),
                    ),
                ],
            )
            .unwrap();
        let older = capture(metal3, &scene, 96, 64, 1.0, 0.0).unwrap();
        let newer = capture(metal4, &scene, 96, 64, 1.0, 0.0).unwrap();
        assert_eq!(older.frame.render_executions, 4);
        assert_eq!(newer.frame.render_executions, 4);
        let cutout_alpha = (29 * 96 + 93) * 4 + 3;
        assert_eq!(older.rgba[cutout_alpha], 0);
        assert!(older.rgba[(29 * 96 + 27) * 4] > older.rgba[0]);
        let max_diff = older.rgba.iter().zip(newer.rgba.iter()).map(|(&a, &b)| a.abs_diff(b)).max().unwrap();
        assert_eq!(max_diff, 0, "maximum Metal submission pixel difference");
    });
}

fn draw(context: &GpuContext, residency: &Residency, blur: &mut LargeBlur) -> [u16; 4] {
    let Queue::Metal3(queue) = &context.queue else { unreachable!("explicit Metal 3 context") };
    let finish = |frame: Metal3Frame| {
        let prepared = frame.finish().unwrap();
        prepared.submit(None, false, None::<fn(SubmitResult)>).unwrap();
        prepared.wait().unwrap();
    };
    let frame = Metal3Frame::new(queue).unwrap();
    frame.use_residency(residency.set());
    let descriptor = target::pass_descriptor(blur.target(), None, MTLLoadAction::Clear, [0.25, 0.5, 0.75, 1.0]);
    let pass = frame.render(&descriptor, None, RenderProfile::Color).unwrap();
    blur.end_prefix(pass, None, false);
    let output = blur.filter(&frame, &context.legacy().kawase, 24.0).unwrap();
    finish(frame);

    // Wait for the optical frame to retire before copying its untracked heap texture.
    let readback = Metal3Frame::new(queue).unwrap();
    readback.use_residency(residency.set());
    let pixels = target::shared_buffer(context.device(), 8192).unwrap();
    readback.copy_texture(&output, &pixels, MTLSize { width: 32, height: 32, depth: 1 }, 256, 8192).unwrap();
    finish(readback);
    unsafe { pixels.contents().cast::<[u16; 4]>().as_ptr().read() }
}
