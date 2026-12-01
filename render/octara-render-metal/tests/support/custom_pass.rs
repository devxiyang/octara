use super::{Metal, fixtures};
use objc2::rc::autoreleasepool;
use objc2_foundation::NSString;
use objc2_metal::*;
use octara_model::{
    capture::{PaintFallback, PaintOutcome, PaintSample},
    custom::{CustomPass, CustomPassMode},
    geometry::Rect,
    identity::NodeId,
    paint::{CustomPaint, FrameScene, Item, PaintInput, PaintMount, PaintProgram},
    theme::{Color, rgb},
};
use octara_render_metal::{MetalPass, MetalPassEncoder, MetalTextureFence};
use std::{
    num::NonZeroU64,
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

fn sample(revision: u64) -> Option<PaintSample> {
    Some(PaintSample { revision, sampled_at: Duration::from_millis(revision) })
}

fn scene(program: PaintProgram, mount: PaintMount, input: PaintInput) -> FrameScene {
    let source = NodeId::default();
    fixtures::list(
        (40.0, 32.0),
        Color::BLACK,
        [
            Item::PushClip { source, rect: Rect::new(6.0, 0.0, 20.0, 32.0), radius: [0.0; 4] },
            Item::Custom(CustomPaint {
                fallback: fixtures::quad(Rect::new(4.0, 4.0, 16.0, 16.0), 7.0, rgb(0x00ff00)),
                program,
                mount,
                exiting: false,
                input,
                opacity: 0.5,
            }),
            Item::PopClip,
        ],
    )
}

#[test]
fn native_custom_pass_retains_by_mount_and_input_version() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let source = NSString::from_str(
            "#include <metal_stdlib>\nusing namespace metal;\n\
             kernel void author_fill(texture2d<float, access::write> target [[texture(0)]],\n\
             constant float4& color [[buffer(0)]], uint2 p [[thread_position_in_grid]]) { target.write(color, p); }",
        );
        let library = metal.device.newLibraryWithSource_options_error(&source, None).unwrap();
        let function = library.newFunctionWithName(&NSString::from_str("author_fill")).unwrap();
        let pipeline = metal.device.newComputePipelineStateWithFunction_error(&function).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let binding = MetalPassEncoder::new({
            let calls = calls.clone();
            move |pass| {
                calls.fetch_add(1, Ordering::Relaxed);
                assert_eq!(pass.target.pixelFormat(), MetalPass::FORMAT);
                assert_eq!(pass.target.width(), pass.size[0] as usize);
                assert_eq!(pass.target.height(), pass.size[1] as usize);
                assert_eq!(pass.rect, Rect::new(0.0, 0.0, 16.0, 16.0));
                assert_eq!(pass.radius, [7.0; 4]);
                assert_eq!(pass.sampled_at, None);
                assert!(std::ptr::eq(pass.device, &*pass.command_buffer.device()));
                let color = pass.input.data::<[f32; 4]>().expect("frozen color data");
                pass.compute(|encoder| {
                    encoder.setComputePipelineState(&pipeline);
                    // The texture is writable and the pipeline declares a float4 input at index zero.
                    unsafe {
                        encoder.setTexture_atIndex(Some(pass.target), 0);
                        encoder.setBytes_length_atIndex(NonNull::from(color).cast(), size_of_val(color), 0);
                    }
                    let [width, height] = pass.size.map(|size| size as usize);
                    encoder.dispatchThreadgroups_threadsPerThreadgroup(
                        MTLSize { width, height, depth: 1 },
                        MTLSize { width: 1, height: 1, depth: 1 },
                    );
                    Ok(())
                })?;
                pass.render(|_| Ok(()))
            }
        });
        let program: PaintProgram = CustomPass::new(CustomPassMode::Retained).with_backend(binding).into();
        let mount = PaintMount::default();
        let red = Arc::new([1.0f32, 0.0, 0.0, 1.0]);
        let blue = Arc::new([0.0f32, 0.0, 1.0, 1.0]);
        let make_scene = |mount: PaintMount, version: &Arc<[f32; 4]>, params| {
            scene(program.clone(), mount, PaintInput::with_data(params, version.clone()))
        };
        let initial = make_scene(mount.clone(), &red, [0.0; 4]);
        let (pixels, frame) = metal.capture(&initial, 1.0, sample(1));
        assert_eq!(frame.receipts[0].outcome, PaintOutcome::Rendered);
        assert_eq!(frame.profile.canvas_pixels, 16 * 16);
        assert_eq!(pixels.pixel(10, 12), Some([188, 0, 0, 255]));
        assert_eq!(pixels.pixel(5, 12), Some([0, 0, 0, 255]));
        assert_eq!(pixels.pixel(6, 4), Some([0, 0, 0, 255]));

        let unchanged = make_scene(mount.clone(), &red, [0.0; 4]);
        let (pixels, frame) = metal.capture(&unchanged, 1.0, sample(2));
        assert_eq!(frame.receipts[0].outcome, PaintOutcome::Retained { revision: Some(1) });
        assert_eq!((frame.profile.canvas_pixels, frame.profile.retained_canvases), (0, 1));
        assert_eq!(pixels.pixel(10, 12), Some([188, 0, 0, 255]));
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        let recolored = make_scene(mount.clone(), &blue, [0.0; 4]);
        let (discard, frame) = metal.record_capture(&recolored, 1.0, sample(3));
        assert_eq!(frame.receipts[0].outcome, PaintOutcome::Rendered);
        drop(discard);
        let (pixels, frame) = metal.capture(&recolored, 1.0, sample(4));
        assert_eq!(frame.receipts[0].outcome, PaintOutcome::Rendered);
        assert_eq!(pixels.pixel(10, 12), Some([0, 0, 188, 255]));
        assert_eq!(calls.load(Ordering::Relaxed), 3);

        let changed_params = make_scene(mount, &blue, [1.0; 4]);
        let (_, frame) = metal.capture(&changed_params, 1.0, sample(5));
        assert_eq!(frame.receipts[0].outcome, PaintOutcome::Rendered);
        let remounted = make_scene(PaintMount::default(), &blue, [1.0; 4]);
        let (_, frame) = metal.capture(&remounted, 1.0, sample(6));
        assert_eq!(frame.receipts[0].outcome, PaintOutcome::Rendered);
        assert_eq!(calls.load(Ordering::Relaxed), 5);
    });
}

fn clear(pass: &MetalPass<'_>, color: MTLClearColor) -> Result<(), PaintFallback> {
    let descriptor = MTLRenderPassDescriptor::renderPassDescriptor();
    // A render pass descriptor always has color attachment zero.
    let attachment = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
    attachment.setTexture(Some(pass.target));
    attachment.setClearColor(color);
    attachment.setLoadAction(MTLLoadAction::Clear);
    attachment.setStoreAction(MTLStoreAction::Store);
    let encoder = pass.command_buffer.renderCommandEncoderWithDescriptor(&descriptor).ok_or(PaintFallback::EncodingFailed)?;
    encoder.endEncoding();
    Ok(())
}

#[test]
fn retained_custom_pass_preserves_in_flight_outputs_on_the_ui_queue() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let program: PaintProgram = CustomPass::new(CustomPassMode::Retained)
            .with_backend(MetalPassEncoder::new(|pass| {
                let [red, green, blue, alpha] = pass.input.params.map(f64::from);
                clear(&pass, MTLClearColor { red, green, blue, alpha })
            }))
            .into();
        let mount = PaintMount::default();
        let red = scene(program.clone(), mount.clone(), [1.0, 0.0, 0.0, 1.0].into());
        let blue = scene(program, mount, [0.0, 0.0, 1.0, 1.0].into());
        let gate = MetalTextureFence::new(metal.device.newSharedEvent().unwrap(), NonZeroU64::MIN);

        let first = metal.queue.commandBuffer().unwrap();
        gate.encode_wait(&first);
        let (read_first, first_frame) = metal.record_readback(first.clone(), None, &red, 1.0, sample(1));
        first.commit();
        let second = metal.queue.commandBuffer().unwrap();
        let (read_second, second_frame) = metal.record_readback(second.clone(), None, &red, 1.0, sample(2));
        second.commit();
        let third = metal.queue.commandBuffer().unwrap();
        let (read_third, third_frame) = metal.record_readback(third.clone(), None, &blue, 1.0, sample(3));
        third.commit();
        gate.event().setSignaledValue(gate.value().get());

        assert_eq!(first_frame.receipts[0].outcome, PaintOutcome::Rendered);
        assert_eq!(second_frame.receipts[0].outcome, PaintOutcome::Retained { revision: Some(1) });
        assert_eq!(third_frame.receipts[0].outcome, PaintOutcome::Rendered);
        assert_eq!(read_first().pixel(10, 12), Some([188, 0, 0, 255]));
        assert_eq!(read_second().pixel(10, 12), Some([188, 0, 0, 255]));
        assert_eq!(read_third().pixel(10, 12), Some([0, 0, 188, 255]));
    });
}

#[test]
fn retained_custom_pass_retry_damages_only_its_visible_region() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let attempts = AtomicUsize::new(0);
        let program: PaintProgram = CustomPass::new(CustomPassMode::Retained)
            .with_backend(MetalPassEncoder::new(move |pass| {
                if attempts.fetch_add(1, Ordering::Relaxed) == 0 {
                    return Err(PaintFallback::PreparationFailed);
                }
                clear(&pass, MTLClearColor { red: 1.0, green: 0.0, blue: 0.0, alpha: 1.0 })
            }))
            .into();
        let list = scene(program, PaintMount::default(), PaintInput::default());
        let (failed, frame) = metal.capture(&list, 1.0, sample(1));
        assert_eq!(frame.receipts[0].outcome, PaintOutcome::Fallback { reason: PaintFallback::PreparationFailed });
        assert_eq!(failed.pixel(10, 12), Some([0, 255, 0, 255]));
        let (retried, frame) = metal.capture(&list, 1.0, sample(2));
        assert_eq!(frame.receipts[0].outcome, PaintOutcome::Rendered);
        assert!(frame.profile.damage_area_ratio < 0.30, "{:?}", frame.profile);
        assert_eq!(retried.pixel(10, 12), Some([188, 0, 0, 255]));
    });
}

#[test]
fn volatile_custom_pass_updates_damage_and_falls_back_when_recording_fails() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let program: PaintProgram = CustomPass::new(CustomPassMode::Volatile)
            .with_backend(MetalPassEncoder::new(|pass| {
                assert_eq!(pass.rect, Rect::new(4.0, 4.0, 16.0, 16.0));
                let revision = pass.sampled_at.unwrap().as_millis();
                let color = MTLClearColor { red: f64::from(revision == 1), green: 0.0, blue: f64::from(revision == 2), alpha: 1.0 };
                clear(&pass, color)?;
                if revision == 3 { Err(PaintFallback::EncodingFailed) } else { Ok(()) }
            }))
            .into();
        let list = scene(program, PaintMount::default(), PaintInput::default());
        let (first, frame) = metal.capture(&list, 1.0, sample(1));
        assert_eq!(frame.receipts[0].outcome, PaintOutcome::Rendered);
        assert_eq!(first.pixel(10, 12), Some([188, 0, 0, 255]));
        let (next, frame) = metal.capture(&list, 1.0, sample(2));
        assert_eq!(frame.receipts[0].outcome, PaintOutcome::Rendered);
        assert_eq!(next.pixel(10, 12), Some([0, 0, 188, 255]));
        assert!(frame.profile.partial_raster, "{:?}", frame.profile);
        let (failed, frame) = metal.capture(&list, 1.0, sample(3));
        assert_eq!(frame.receipts[0].outcome, PaintOutcome::Fallback { reason: PaintFallback::EncodingFailed });
        assert_eq!(failed.pixel(10, 12), Some([0, 255, 0, 255]));

        let unsupported = scene(CustomPass::new(CustomPassMode::Retained).into(), PaintMount::default(), PaintInput::default());
        let (pixels, frame) = metal.capture(&unsupported, 1.0, sample(4));
        assert_eq!(frame.receipts[0].outcome, PaintOutcome::Fallback { reason: PaintFallback::UnsupportedProgram });
        assert_eq!(pixels.pixel(10, 12), Some([0, 255, 0, 255]));
    });
}
