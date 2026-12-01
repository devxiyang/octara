//! Offscreen Metal render and readback on a real device.

#![cfg(any(target_os = "macos", all(target_os = "ios", target_abi = "sim")))]

#[path = "support/custom_pass.rs"]
mod custom_pass;
#[path = "support/fixtures.rs"]
mod fixtures;
#[path = "support/glass.rs"]
mod glass;
#[path = "support/parity.rs"]
mod parity;
#[path = "support/shader_backdrop.rs"]
mod shader_backdrop;

use objc2::{
    rc::{Retained, autoreleasepool},
    runtime::ProtocolObject,
};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFRetained, CFType};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetIOSurface, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferMetalCompatibilityKey, kCVPixelFormatType_32BGRA, kCVReturnSuccess,
};
use objc2_metal::*;
use octara_model::capture::{PaintOutcome, PaintReceipt, PaintSample};
use octara_model::geometry::{Rect, Size, Vec2};
use octara_model::identity::NodeId;
use octara_model::image::ExternalTextureHandle;
use octara_model::paint::{
    ChunkRef, CustomPaint, ExternalTexturePaint, FrameScene, Image, Item, PaintMount, PaintProgram, Part, Picture, ScrollPlacement,
    ScrollPlacements, Shadow, TransitionPaint,
};
use octara_model::style::Transform3D;
use octara_model::theme::{Color, rgb};
use octara_render::{CpuRenderer, OutputColor};
use octara_render_metal::{
    MetalEncodedFrame, MetalRenderer, MetalSurfaceId, MetalSurfaceTarget, MetalTextureCache, MetalTextureFence,
    external_texture_from_iosurface, external_texture_from_iosurface_with_fence, external_texture_from_metal,
    external_texture_from_metal_with_fence, publish_metal_texture_frame,
};
use std::{
    num::NonZeroU64,
    ptr::{self, NonNull},
    sync::Arc,
    time::Duration,
};

struct Metal {
    renderer: MetalRenderer,
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
}

impl Metal {
    fn new() -> Option<Self> {
        let Some(device) = MTLCreateSystemDefaultDevice() else {
            assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a Metal device is required");
            eprintln!("no Metal device: skipped");
            return None;
        };
        let queue = device.newCommandQueue().expect("Metal command queue");
        let renderer = MetalRenderer::new(device.clone()).expect("Metal renderer");
        Some(Self { renderer, device, queue })
    }

    fn capture(&mut self, list: &FrameScene, scale: f32, sample: Option<PaintSample>) -> (Picture, MetalEncodedFrame) {
        let (finish, frame) = self.record_capture(list, scale, sample);
        (finish(), frame)
    }

    fn record_capture(
        &mut self,
        list: &FrameScene,
        scale: f32,
        sample: Option<PaintSample>,
    ) -> (impl FnOnce() -> Picture + use<>, MetalEncodedFrame) {
        self.record_capture_on(None, list, scale, sample)
    }

    fn record_capture_on(
        &mut self,
        surface: Option<&MetalSurfaceId>,
        list: &FrameScene,
        scale: f32,
        sample: Option<PaintSample>,
    ) -> (impl FnOnce() -> Picture + use<>, MetalEncodedFrame) {
        let command = self.queue.commandBuffer().expect("Metal frame command buffer");
        let (read, frame) = self.record_readback(command.clone(), surface, list, scale, sample);
        (
            move || {
                command.commit();
                read()
            },
            frame,
        )
    }

    fn record_readback(
        &mut self,
        command: Retained<ProtocolObject<dyn MTLCommandBuffer>>,
        surface: Option<&MetalSurfaceId>,
        list: &FrameScene,
        scale: f32,
        sample: Option<PaintSample>,
    ) -> (impl FnOnce() -> Picture + use<>, MetalEncodedFrame) {
        let width = (list.size.width * scale).ceil().max(1.0) as usize;
        let height = (list.size.height * scale).ceil().max(1.0) as usize;
        // These fixtures use 2D extents within the Metal device's limits.
        let descriptor = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::RGBA8Unorm,
                width,
                height,
                false,
            )
        };
        descriptor.setStorageMode(MTLStorageMode::Private);
        descriptor.setUsage(MTLTextureUsage::RenderTarget);
        let target = self.device.newTextureWithDescriptor(&descriptor).expect("offscreen Metal target");
        let color = OutputColor::SrgbStraight;
        let frame = match surface {
            Some(id) => self.renderer.encode_surface(&command, MetalSurfaceTarget { id, texture: &target, color }, list, scale, sample),
            None => self.renderer.encode(&command, &target, list, scale, color, sample),
        }
        .expect("encode Metal frame");
        let row_bytes = width * 4;
        let pitch = row_bytes.next_multiple_of(256);
        let length = pitch * height;
        let buffer = self.device.newBufferWithLength_options(length, MTLResourceOptions::StorageModeShared).expect("Metal readback buffer");
        let blit = command.blitCommandEncoder().expect("Metal readback blit");
        // SAFETY: the copy covers the full texture and the buffer has a padded row for every row.
        unsafe {
            blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
                &target, 0, 0, MTLOrigin { x: 0, y: 0, z: 0 }, MTLSize { width, height, depth: 1 }, &buffer, 0, pitch, 0,
            );
        }
        blit.endEncoding();
        let read = move || {
            wait_for_command(&command);
            // SAFETY: the completed blit initialized each row's pixel bytes in the retained shared buffer.
            let mut rgba = Vec::with_capacity(row_bytes * height);
            for y in 0..height {
                let row = unsafe { std::slice::from_raw_parts(buffer.contents().cast::<u8>().as_ptr().add(y * pitch), row_bytes) };
                rgba.extend_from_slice(row);
            }
            Picture::new(width as u32, height as u32, rgba).unwrap()
        };
        (read, frame)
    }
}

fn wait_for_command(command: &ProtocolObject<dyn MTLCommandBuffer>) {
    command.waitUntilCompleted();
    assert_eq!(command.status(), MTLCommandBufferStatus::Completed, "{:?}", command.error());
}

#[test]
fn a_text_reveal_changes_one_slot_and_preserves_glyph_instances() {
    use octara_model::geometry::point;
    use octara_model::motion::{RevealCurve, TextRevealSample};

    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let mut cpu = CpuRenderer::new();
        #[cfg(feature = "wgpu")]
        let mut portable = wgpu_or_skip();
        let content = fixtures::glyphs("ＡＢＣ", point(4.0, 30.0), 24.0, Color::WHITE);
        let list = FrameScene::new(Size::new(88.0, 40.0), Color::BLACK, vec![Part::item(content)]);
        let surface = MetalSurfaceId::default();
        let reveals = [
            TextRevealSample { byte_limit: 3, opaque_through: 3, curve: RevealCurve::Cutoff, tint: None },
            TextRevealSample {
                byte_limit: 9,
                opaque_through: 3,
                curve: RevealCurve::Gradient { frontier: 0.0, trail: 6.0 },
                tint: Some(rgb(0xff0000)),
            },
            TextRevealSample { byte_limit: 9, opaque_through: 9, curve: RevealCurve::Cutoff, tint: None },
        ];
        for (revision, reveal) in reveals.into_iter().enumerate() {
            let list = list.clone().with_reveals(vec![(NodeId::default(), reveal)]);
            let sample = PaintSample { revision: revision as u64, sampled_at: Duration::ZERO };
            let (finish, frame) = metal.record_capture_on(Some(&surface), &list, 1.0, Some(sample));
            let pic = finish();
            let reference = cpu.render(&list, 1.0);
            parity::compare("CPU and Metal text reveal", &reference, &pic);
            #[cfg(feature = "wgpu")]
            if let Some(portable) = &mut portable {
                parity::compare("CPU and wgpu text reveal", &reference, &portable.render(&list, 1.0));
            }
            if revision > 0 {
                let profile = frame.profile;
                assert!(profile.retained_prepare, "{profile:?}");
                assert_eq!(profile.instance_upload_bytes, 0);
                assert_eq!(profile.atlas_upload_bytes, 0);
                assert_eq!(profile.spatial_upload_bytes, size_of::<octara_render::CompositorSlot>() as u64);
            }
        }
    });
}

#[test]
fn group_opacity_reuses_its_isolated_layer_until_content_changes() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let mut cpu = CpuRenderer::new();
        let make_scene = |alpha, right_color| {
            fixtures::list(
                (80.0, 32.0),
                Color::BLACK,
                [
                    Item::PushLayer { source: NodeId::default(), opacity: alpha },
                    Item::Quad(fixtures::quad(Rect::new(3.0, 3.0, 21.0, 21.0), 0.0, Color::WHITE)),
                    Item::Quad(fixtures::quad(Rect::new(13.0, 8.0, 21.0, 21.0), 0.0, right_color)),
                    Item::PopLayer,
                ],
            )
        };
        for (alpha, right_color, reused) in
            [(0.25, rgb(0xff0000), false), (0.65, rgb(0xff0000), true), (0.35, rgb(0x00ff00), false), (0.85, rgb(0x00ff00), true)]
        {
            let list = make_scene(alpha, right_color);
            let (picture, frame) = metal.capture(&list, 1.0, None);
            parity::compare("CPU and Metal isolated opacity", &cpu.render(&list, 1.0), &picture);
            assert_eq!(frame.profile.layer_pixels == 0, reused, "{:?}", frame.profile);
        }
    });
}

#[test]
fn perspective_tilt_and_flip_match_the_reference() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let mut cpu = CpuRenderer::new();
        #[cfg(feature = "wgpu")]
        let mut wgpu = wgpu_or_skip();
        for (name, angle, perspective) in [("tilt", 36.0, 94.0), ("flip", 133.0, 94.0), ("near-plane tilt", 67.0, 24.0)] {
            let source = NodeId::default();
            let card = Rect::new(19.0, 16.0, 58.0, 42.0);
            let transform = Transform3D::default().perspective(perspective).rotate_x(17.0).rotate_y(angle);
            let list = fixtures::list(
                (98.0, 74.0),
                rgb(0x283449),
                [
                    Item::PushLayer { source, opacity: 0.82 },
                    Item::PushClip { source, rect: Rect::new(26.25, 14.75, 49.0, 46.0), radius: [9.0; 4] },
                    Item::PushTransform { source, rect: card, transform },
                    Item::PushClip { source, rect: card, radius: [7.0; 4] },
                    Item::Quad(fixtures::quad(card, 0.0, rgb(0xef2020))),
                    Item::Quad(fixtures::quad(Rect::new(41.0, 22.0, 29.0, 30.0), 3.0, rgb(0x209930))),
                    Item::PopClip,
                    Item::PopLayer,
                    Item::PopClip,
                    Item::PopLayer,
                    Item::Quad(fixtures::quad(Rect::new(46.0, 32.0, 8.0, 12.0), 0.0, Color::WHITE)),
                ],
            );
            for scale in [1.0, 2.0] {
                let reference = cpu.render(&list, scale);
                let (native, frame) = metal.capture(&list, scale, None);
                assert!(frame.profile.layer_pixels > 0);
                assert_eq!(native.pixel((48.0 * scale) as u32, (35.0 * scale) as u32), Some([255; 4]));
                assert!(native.rgba().as_chunks::<4>().0.iter().any(|p| p[0] > 100 && p[1] < 100), "{name} shows the red side of the card");
                parity::compare(&format!("{name} Metal/CPU at {scale}x"), &reference, &native);
                #[cfg(feature = "wgpu")]
                if let Some(wgpu) = &mut wgpu {
                    let portable = wgpu.render(&list, scale);
                    parity::compare(&format!("{name} wgpu/CPU at {scale}x"), &reference, &portable);
                    parity::compare(&format!("{name} Metal/wgpu at {scale}x"), &portable, &native);
                }
            }
        }
    });
}

#[test]
fn nested_projection_brings_source_pixels_from_outside_the_window() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let source = NodeId::default();
        let card = Rect::new(-83.0, 18.0, 34.0, 38.0);
        let list = fixtures::list(
            (80.0, 74.0),
            Color::WHITE,
            [
                Item::PushTransform { source, rect: card, transform: Transform3D::default().translate(102.0, 0.0, 0.0) },
                Item::PushAxisClip { source, rect: Rect::new(0.0, 25.0, 0.0, 18.0), horizontal: false },
                Item::PushTransform { source, rect: card, transform: Transform3D::default().translate(6.0, 0.0, 0.0) },
                Item::Quad(fixtures::quad(card, 0.0, rgb(0xff0000))),
                Item::PopLayer,
                Item::PopClip,
                Item::PopLayer,
            ],
        );
        let reference = CpuRenderer::new().render(&list, 1.0);
        assert_eq!(reference.pixel(32, 32), Some([255, 0, 0, 255]));
        assert_eq!(reference.pixel(32, 22), Some([255; 4]));
        assert_eq!(reference.pixel(22, 32), Some([255; 4]));
        let (native, _) = metal.capture(&list, 1.0, None);
        assert_eq!(native.rgba(), reference.rgba());
        #[cfg(feature = "wgpu")]
        if let Some(mut wgpu) = wgpu_or_skip() {
            assert_eq!(wgpu.render(&list, 1.0).rgba(), reference.rgba());
        }
    });
}

#[test]
fn external_metal_iosurface_and_core_video_match_the_composite() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let format = MTLPixelFormat::BGRA8Unorm;
        // All three imports have an 8x8 producer texture with visibly different rows.
        let producer =
            fixtures::list((8.0, 8.0), rgb(0x00ff00), [Item::Quad(fixtures::quad(Rect::new(0.0, 0.0, 8.0, 4.0), 0.0, rgb(0xff0000)))]);
        let packed = Image::rgba(8, 8, [[255, 0, 0, 255].repeat(32), [0, 255, 0, 255].repeat(32)].concat());
        let rect = Rect::new(9.0, 9.0, 39.0, 29.0);
        let bounds = Rect::new(12.0, 11.0, 33.0, 25.0);
        let reference_list = external_scene(parity::sample(&packed, rect, bounds, 6.0, 0.74), bounds);
        let reference = CpuRenderer::new().render(&reference_list, 1.0);
        let list = |texture: ExternalTextureHandle| {
            assert_eq!(texture.size(), (8, 8));
            external_scene(
                Item::ExternalTexture(ExternalTexturePaint {
                    source: NodeId::default(),
                    texture,
                    rect,
                    bounds,
                    radius: [6.0; 4],
                    opacity: 0.74,
                }),
                bounds,
            )
        };
        // Both native producers submit their writes on the compositor's queue.
        let descriptor = unsafe { MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(format, 8, 8, false) };
        descriptor.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
        let raw = metal.device.newTextureWithDescriptor(&descriptor).unwrap();
        produce(&mut metal, &raw, &producer);
        check_external(&mut metal, list(external_texture_from_metal(raw).unwrap()), &reference, "retained Metal texture");

        let pixels = producer_pixel_buffer();
        let surface = CVPixelBufferGetIOSurface(Some(&pixels)).expect("IOSurface-backed fixture");
        let storage = if cfg!(target_os = "macos") && !metal.device.supportsFamily(MTLGPUFamily::Apple1) {
            MTLStorageMode::Managed
        } else {
            MTLStorageMode::Shared
        };
        descriptor.setStorageMode(storage);
        let target = metal.device.newTextureWithDescriptor_iosurface_plane(&descriptor, &surface, 0).expect("IOSurface producer target");
        produce(&mut metal, &target, &producer);
        drop(target);

        let count = surface.use_count();
        let iosurface_list = list(external_texture_from_iosurface(&metal.device, &surface, format).unwrap());
        let (finish, frame) = metal.record_capture(&iosurface_list, 1.0, Some(PaintSample { revision: 1, sampled_at: Duration::ZERO }));
        drop(iosurface_list);
        assert!(surface.use_count() > count, "an unsubmitted command keeps the IOSurface in use");
        let captured = finish();
        assert_eq!(surface.use_count(), count, "the completed command releases the IOSurface use count");
        assert_eq!(frame.profile.atlas_upload_bytes, 0);
        parity::compare("IOSurface", &reference, &captured);

        autoreleasepool(|_| {
            let abandoned = list(external_texture_from_iosurface(&metal.device, &surface, format).unwrap());
            let (unsubmitted, _) = metal.record_capture(&abandoned, 1.0, None);
            drop(unsubmitted);
        });
        let empty = fixtures::list((60.0, 46.0), Color::BLACK, []);
        metal.capture(&empty, 1.0, None);
        assert_eq!(surface.use_count(), count, "the next recording releases the abandoned surface use count");

        let cache = MetalTextureCache::new(&metal.device).unwrap();
        let video_list = list(cache.texture(&pixels, format).unwrap());
        drop(cache);
        drop(pixels);
        drop(surface);
        check_external(&mut metal, video_list, &reference, "Core Video texture");
    });
}

#[test]
fn external_metal_fences_order_producer_writes_and_readers_on_separate_queues() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let producer = metal.device.newCommandQueue().unwrap();
        let second_consumer = metal.device.newCommandQueue().unwrap();
        let start = MetalTextureFence::new(metal.device.newSharedEvent().unwrap(), NonZeroU64::MIN);
        let second_read = MetalTextureFence::new(metal.device.newSharedEvent().unwrap(), NonZeroU64::MIN);
        let event = metal.device.newSharedEvent().unwrap();
        let ready = MetalTextureFence::new(event.clone(), NonZeroU64::MIN);
        let format = MTLPixelFormat::BGRA8Unorm;
        // The producer writes two allocations. Two views of the second one are
        // visible to the compositor and must be published as a group.
        let descriptor = unsafe { MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(format, 8, 8, false) };
        descriptor.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
        let raw = metal.device.newTextureWithDescriptor(&descriptor).unwrap();
        let pixels = producer_pixel_buffer();
        let surface = CVPixelBufferGetIOSurface(Some(&pixels)).unwrap();
        let storage = if cfg!(target_os = "macos") && !metal.device.supportsFamily(MTLGPUFamily::Apple1) {
            MTLStorageMode::Managed
        } else {
            MTLStorageMode::Shared
        };
        descriptor.setStorageMode(storage);
        let shared = metal.device.newTextureWithDescriptor_iosurface_plane(&descriptor, &surface, 0).unwrap();
        let from_metal = external_texture_from_metal_with_fence(raw.clone(), ready.clone()).unwrap();
        let from_surface = external_texture_from_iosurface_with_fence(&metal.device, &surface, format, ready.clone()).unwrap();
        let from_video = MetalTextureCache::new(&metal.device).unwrap().texture_with_fence(&pixels, format, ready.clone()).unwrap();
        let handles = [&from_metal, &from_surface, &from_video];
        let list = fixtures::list(
            (24.0, 8.0),
            Color::BLACK,
            handles.iter().enumerate().map(|(index, texture)| {
                let rect = Rect::new(index as f32 * 8.0, 0.0, 8.0, 8.0);
                Item::ExternalTexture(ExternalTexturePaint {
                    source: NodeId::default(),
                    texture: (*texture).clone(),
                    rect,
                    bounds: rect,
                    radius: [0.0; 4],
                    opacity: 1.0,
                })
            }),
        );
        assert!(handles.iter().all(|handle| handle.frame_revision() == Some(NonZeroU64::MIN)));

        let first_producer = producer.commandBuffer().unwrap();
        start.encode_wait(&first_producer);
        clear_texture(&first_producer, &raw, [1.0, 0.0, 0.0]);
        clear_texture(&first_producer, &shared, [0.0, 1.0, 0.0]);
        ready.encode_signal(&first_producer);
        let first_command = metal.queue.commandBuffer().unwrap();
        let (first, first_profile) = metal.record_readback(first_command.clone(), None, &list, 1.0, None);
        let second_command = second_consumer.commandBuffer().unwrap();
        second_read.encode_wait(&second_command);
        let (second, _) = metal.record_readback(second_command.clone(), None, &list, 1.0, None);

        let revision = NonZeroU64::new(2).unwrap();
        let ready_next = MetalTextureFence::new(event.clone(), revision);
        assert!(publish_metal_texture_frame(&handles, NonZeroU64::MIN, ready_next.clone()).is_err());
        assert!(handles.iter().all(|handle| handle.frame_revision() == Some(NonZeroU64::MIN)));
        let waits = publish_metal_texture_frame(&handles, revision, ready_next.clone()).unwrap();
        assert!(handles.iter().all(|handle| handle.frame_revision() == Some(revision)));
        assert_eq!(waits.len(), 3, "one producer fence and one for each pending reader");
        let next_producer = producer.commandBuffer().unwrap();
        for wait in &waits {
            wait.encode_wait(&next_producer);
        }
        clear_texture(&next_producer, &raw, [0.0, 0.0, 1.0]);
        clear_texture(&next_producer, &shared, [1.0, 1.0, 0.0]);
        ready_next.encode_signal(&next_producer);

        first_producer.commit();
        first_command.commit();
        second_command.commit();
        next_producer.commit();
        let next_command = metal.queue.commandBuffer().unwrap();
        let (next, _) = metal.record_readback(next_command.clone(), None, &list, 1.0, None);
        next_command.commit();
        let read_before_write = waits
            .iter()
            .filter(|wait| !ptr::eq(wait.event(), &*event))
            .any(|wait| wait.event().waitUntilSignaledValue_timeoutMS(wait.value().get(), 250));
        start.event().setSignaledValue(start.value().get());
        let first = first();
        let write_before_second_read = event.waitUntilSignaledValue_timeoutMS(revision.get(), 250);
        second_read.event().setSignaledValue(second_read.value().get());
        let second = second();
        let next = next();
        wait_for_command(&first_producer);
        wait_for_command(&next_producer);

        assert!(!read_before_write, "the consumers wait for the producer's first frame");
        assert!(!write_before_second_read, "one completed consumer cannot release another consumer's read");
        assert_eq!(first_profile.profile.atlas_upload_bytes, 0);
        for captured in [first, second] {
            assert_eq!(captured.pixel(4, 4), Some([255, 0, 0, 255]));
            for x in [12, 20] {
                assert_eq!(captured.pixel(x, 4), Some([0, 255, 0, 255]));
            }
        }
        assert_eq!(next.pixel(4, 4), Some([0, 0, 255, 255]));
        for x in [12, 20] {
            assert_eq!(next.pixel(x, 4), Some([255, 255, 0, 255]));
        }

        let sample = Some(PaintSample { revision: 1, sampled_at: Duration::ZERO });
        let (backed, _) = metal.capture(&list, 1.0, sample);
        let (reused, frame) = metal.record_capture(&list, 1.0, sample);
        assert_eq!(frame.profile.damage_area_ratio, 0.0);
        let revision = NonZeroU64::new(3).unwrap();
        let ready = MetalTextureFence::new(event, revision);
        let waits = publish_metal_texture_frame(&handles, revision, ready.clone()).unwrap();
        assert_eq!(waits.len(), 1, "copying retained backing pixels registers no external read");
        assert_eq!(reused().rgba(), backed.rgba());
        let producer = producer.commandBuffer().unwrap();
        for wait in waits {
            wait.encode_wait(&producer);
        }
        ready.encode_signal(&producer);
        producer.commit();
        wait_for_command(&producer);
    });
}

#[test]
fn dropping_an_unsubmitted_metal_frame_releases_its_external_reads() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let event = metal.device.newSharedEvent().unwrap();
        event.setSignaledValue(1);
        let format = MTLPixelFormat::BGRA8Unorm;
        let pixels = producer_pixel_buffer();
        let surface = CVPixelBufferGetIOSurface(Some(&pixels)).unwrap();
        let use_count = surface.use_count();
        let producer = metal.device.newCommandQueue().unwrap();
        let revision = NonZeroU64::new(2).unwrap();
        let ready_next = MetalTextureFence::new(event.clone(), revision);
        let waits = autoreleasepool(|_| {
            let ready = MetalTextureFence::new(event.clone(), NonZeroU64::MIN);
            let handle = external_texture_from_iosurface_with_fence(&metal.device, &surface, format, ready).unwrap();
            let list = fixtures::list(
                (8.0, 8.0),
                Color::BLACK,
                [Item::ExternalTexture(ExternalTexturePaint {
                    source: NodeId::default(),
                    texture: handle.clone(),
                    rect: Rect::new(0.0, 0.0, 8.0, 8.0),
                    bounds: Rect::new(0.0, 0.0, 8.0, 8.0),
                    radius: [0.0; 4],
                    opacity: 1.0,
                })],
            );
            let (unsubmitted, _) = metal.record_capture(&list, 1.0, None);
            let waits = publish_metal_texture_frame(&[&handle], revision, ready_next.clone()).unwrap();
            assert_eq!(waits.len(), 2);
            assert_eq!(waits.iter().find(|wait| !ptr::eq(wait.event(), &*event)).unwrap().event().signaledValue(), 0);
            drop(unsubmitted);
            drop(metal);
            waits
        });
        assert_eq!(surface.use_count(), use_count, "discarding the recording releases its IOSurface owner");
        let producer = producer.commandBuffer().unwrap();
        for wait in waits {
            assert!(wait.event().waitUntilSignaledValue_timeoutMS(wait.value().get(), 1000), "the producer can reuse storage");
            wait.encode_wait(&producer);
        }
        ready_next.encode_signal(&producer);
        producer.commit();
        wait_for_command(&producer);
    });
}

fn clear_texture(command: &ProtocolObject<dyn MTLCommandBuffer>, texture: &ProtocolObject<dyn MTLTexture>, [red, green, blue]: [f64; 3]) {
    let pass = MTLRenderPassDescriptor::new();
    // Every render-pass descriptor has a color attachment at index zero.
    let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
    color.setTexture(Some(texture));
    color.setLoadAction(MTLLoadAction::Clear);
    color.setStoreAction(MTLStoreAction::Store);
    color.setClearColor(MTLClearColor { red, green, blue, alpha: 1.0 });
    command.renderCommandEncoderWithDescriptor(&pass).unwrap().endEncoding();
}

fn external_scene(image: Item, bounds: Rect) -> FrameScene {
    let source = NodeId::default();
    fixtures::list(
        (60.0, 46.0),
        rgb(0x101010),
        [
            Item::PushClip { source, rect: Rect::new(13.25, 10.0, 31.0, 28.0), radius: [8.0; 4] },
            Item::PushTransform { source, rect: bounds, transform: Transform3D::default().perspective(90.0).rotate_y(25.0) },
            Item::Shadow(Shadow { source, rect: Rect::new(11.0, 13.0, 35.0, 25.0), radius: [6.0; 4], color: Color::WHITE, blur: 3.0 }),
            image,
            Item::PopLayer,
            Item::PopClip,
            Item::Quad(fixtures::quad(Rect::new(25.0, 18.0, 9.0, 8.0), 0.0, rgb(0x0000ff))),
        ],
    )
}

fn produce(metal: &mut Metal, target: &ProtocolObject<dyn MTLTexture>, list: &FrameScene) {
    let command = metal.queue.commandBuffer().unwrap();
    metal.renderer.encode(&command, target, list, 1.0, OutputColor::SrgbOpaque, None).unwrap();
    command.commit();
    command.waitUntilCompleted();
    assert_eq!(command.status(), MTLCommandBufferStatus::Completed, "{:?}", command.error());
}

fn check_external(metal: &mut Metal, list: FrameScene, reference: &Picture, name: &str) {
    let (finish, frame) = metal.record_capture(&list, 1.0, Some(PaintSample { revision: 2, sampled_at: Duration::ZERO }));
    drop(list);
    let actual = finish();
    assert_eq!(frame.profile.atlas_upload_bytes, 0);
    assert!(!frame.profile.partial_raster);
    assert_eq!(actual.pixel(29, 22), Some([0, 0, 255, 255]));
    parity::compare(name, reference, &actual);
}

fn producer_pixel_buffer() -> CFRetained<CVPixelBuffer> {
    let surface = CFDictionary::<CFType, CFType>::empty();
    // These keys are process-lifetime Core Video constants.
    let keys = unsafe { [kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey] };
    let attrs = CFDictionary::from_slices(&keys, [&*surface as &CFType, CFBoolean::new(true)].as_slice());
    let mut buffer = ptr::null_mut();
    // The attributes request an empty IOSurface property dictionary and Metal compatibility.
    let status = unsafe { CVPixelBufferCreate(None, 8, 8, kCVPixelFormatType_32BGRA, Some(attrs.as_opaque()), NonNull::from(&mut buffer)) };
    assert_eq!(status, kCVReturnSuccess);
    // A successful create transfers the pixel buffer's +1 reference.
    unsafe { CFRetained::from_raw(NonNull::new(buffer).expect("Core Video pixel buffer")) }
}

#[test]
fn mixed_primitives_tiled_paths_and_image_mips_match_the_reference() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let mut cpu = CpuRenderer::new();
        #[cfg(feature = "wgpu")]
        let mut wgpu = wgpu_or_skip();
        for (name, list, scales) in [
            ("opaque mixed scene", parity::scene(Color::WHITE), [1.0, 1.25]),
            ("translucent mixed scene", parity::scene(Color::TRANSPARENT), [1.0, 1.25]),
            ("path fills, strokes, gradients and clips", parity::paths_list(), [1.0, 2.0]),
            ("minified premultiplied image mips", parity::minified_images(), [1.0, 1.25]),
            ("odd dedicated image mips", dedicated_image(), [1.0, 1.25]),
        ] {
            for scale in scales {
                let (native, _) = metal.capture(&list, scale, None);
                let reference = cpu.render(&list, scale);
                parity::compare(&format!("{name} Metal/CPU at {scale}x"), &reference, &native);
                #[cfg(feature = "wgpu")]
                if let Some(wgpu) = &mut wgpu {
                    let portable = wgpu.render(&list, scale);
                    parity::compare(&format!("{name} wgpu/CPU at {scale}x"), &reference, &portable);
                    parity::compare(&format!("{name} Metal/wgpu at {scale}x"), &portable, &native);
                }
            }
        }
    });
}

fn dedicated_image() -> FrameScene {
    let row: Vec<_> = (0..2049).flat_map(|x| if x < 1024 { [255, 64, 0, 128] } else { [0, 32, 255, 200] }).collect();
    let image = Image::rgba(2049, 7, row.repeat(7));
    let rect = Rect::new(2.25, 3.25, 21.0, 8.0);
    fixtures::list((28.0, 16.0), Color::TRANSPARENT, [parity::sample(&image, rect, rect, 2.0, 1.0)])
}

#[test]
fn atlas_slices_and_image_versions_retain_valid_pixels() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let colors = [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [255, 255, 0, 255]];
        // Each padded image fills more than half a slice in both dimensions.
        let images = colors.map(|color| Image::rgba(1025, 1025, color.repeat(1025 * 1025)));
        let scene = || {
            fixtures::list(
                (32.0, 8.0),
                Color::BLACK,
                images.iter().enumerate().map(|(index, image)| {
                    let rect = Rect::new(index as f32 * 8.0, 0.0, 8.0, 8.0);
                    parity::sample(image, rect, rect, 0.0, 1.0)
                }),
            )
        };
        let list = scene();
        let (first, first_frame) = metal.capture(&list, 1.0, None);
        let (reused, reused_frame) = metal.capture(&list, 1.0, None);
        assert!(first_frame.profile.atlas_upload_bytes > 0);
        assert_eq!(reused_frame.profile.atlas_upload_bytes, 0);
        exact(&first, &reused);
        let row = |picture: &Picture| std::array::from_fn(|i| picture.pixel(i as u32 * 8 + 4, 4).unwrap());
        assert_eq!(row(&first), colors);
        let replacement = [255, 0, 255, 255];
        images[1].set(1025, 1025, replacement.repeat(1025 * 1025));
        let (updated, updated_frame) = metal.capture(&scene(), 1.0, None);
        assert!(updated_frame.profile.atlas_upload_bytes > 0);
        assert_eq!(row(&updated), [colors[0], replacement, colors[2], colors[3]]);
        exact(&first, &metal.capture(&list, 1.0, None).0);
    });
}

#[test]
fn five_k_damage_matches_full_metal_and_cpu_byte_for_byte() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let mut cpu = CpuRenderer::new();
        #[cfg(feature = "wgpu")]
        let mut wgpu = wgpu_or_skip();
        let sidebar = damage_sidebar();
        let seed = damage_chunks(&sidebar, true, false);
        let blinking = damage_chunks(&sidebar, false, false);
        let hovered = damage_chunks(&sidebar, false, true);
        let scale = 2.0;
        for (revision, (chunks, offset)) in
            [(seed, 0.0), (blinking, 0.0), (hovered.clone(), 0.0), (hovered.clone(), -38.3)].into_iter().enumerate()
        {
            let list = damage_scene(chunks, offset);
            let sample = PaintSample { revision: revision as u64, sampled_at: Duration::ZERO };
            let (native, frame) = metal.capture(&list, scale, Some(sample));
            let profile = frame.profile;
            if revision == 0 {
                assert_eq!(profile.damage_area_ratio, 1.0);
            } else {
                assert!(
                    profile.partial_raster && (0.0..0.15).contains(&profile.damage_area_ratio) && profile.damage_area_ratio > 0.0,
                    "{profile:?}"
                );
            }
            if revision == 3 {
                assert!(profile.retained_prepare, "{profile:?}");
                assert_eq!(profile.instance_upload_bytes, 0);
                assert_eq!(profile.spatial_upload_bytes, size_of::<octara_render::CompositorSlot>() as u64, "{profile:?}");
            }
            let reference = cpu.render(&list, scale);
            exact(&reference, &native);
            #[cfg(feature = "wgpu")]
            if let Some(wgpu) = &mut wgpu {
                exact(&reference, &wgpu.render(&list, scale));
            }
        }
        let last = damage_scene(hovered, -38.3);
        let (reused, frame) = metal.capture(&last, scale, Some(PaintSample { revision: 4, sampled_at: Duration::ZERO }));
        let profile = frame.profile;
        assert!(profile.partial_raster);
        assert_eq!((profile.damage_area_ratio, profile.draw_batches), (0.0, 0));
        exact(&metal.capture(&last, scale, None).0, &reused);
    });
}

#[test]
fn interleaved_surfaces_keep_independent_backing_and_spatial_plans() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let surfaces = [MetalSurfaceId::default(), MetalSurfaceId::default()];
        let sidebar = damage_sidebar();
        let mut scenes = [damage_scene(damage_chunks(&sidebar, true, false), 0.0), damage_scene(damage_chunks(&sidebar, false, true), 0.0)];
        scenes[1].size = Size::new(1280.0, 720.0);
        let mut cpu = CpuRenderer::new();

        for revision in 0..3 {
            for (id, list) in surfaces.iter().zip(&scenes) {
                let sample = Some(PaintSample { revision, sampled_at: Duration::ZERO });
                let (finish, frame) = metal.record_capture_on(Some(id), list, 1.0, sample);
                let picture = finish();
                if revision == 0 {
                    exact(&cpu.render(list, 1.0), &picture);
                } else {
                    assert!(frame.profile.retained_prepare, "{:?}", frame.profile);
                    assert!(frame.profile.partial_raster, "{:?}", frame.profile);
                    assert_eq!(frame.profile.damage_area_ratio, 0.0);
                    exact(&cpu.render(list, 1.0), &picture);
                }
            }
            // A capture uses a third, independent stream on the same renderer.
            metal.capture(&scenes[0], 0.25, None);
        }
    });
}

#[test]
fn overscan_shadows_submit_only_their_uncovered_pixels() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let size = Size::new(512.0, 192.0);
        let scene = |chunks| FrameScene::from_chunks(size, Color::WHITE, chunks, ScrollPlacements::default());
        let mut chunks = (0..32u32)
            .map(|i| {
                let rect = Rect::new(24.0 + i as f32 * 14.0, if i.is_multiple_of(2) { 42.0 } else { 66.0 }, 22.0, 24.0);
                ChunkRef::new(Arc::from([Part::item(Item::Shadow(Shadow {
                    source: NodeId::default(),
                    rect,
                    radius: [3.0; 4],
                    color: Color::BLACK.multiply_alpha(0.45),
                    blur: 12.0,
                }))]))
            })
            .collect::<Vec<_>>();
        let (_, baseline) = metal.capture(&scene(Arc::from(chunks.as_slice())), 1.0, None);
        let baseline = baseline.profile;
        chunks.extend(
            [Rect::new(0.0, 0.0, 258.0, 99.25), Rect::new(244.0, 0.0, 268.0, 99.25)]
                .map(|rect| ChunkRef::new(Arc::from([Part::item(Item::Quad(fixtures::quad(rect, 0.0, Color::WHITE)))]))),
        );
        let occluded = scene(chunks.into());
        let (actual, frame) = metal.capture(&occluded, 1.0, None);
        let profile = frame.profile;
        assert_eq!(baseline.shadow_culled_pixels, 0);
        assert_eq!(profile.shadow_candidate_pixels, baseline.shadow_candidate_pixels);
        let submitted = profile.shadow_candidate_pixels - profile.shadow_culled_pixels;
        assert!(submitted > 0 && submitted < profile.shadow_candidate_pixels / 4, "{profile:?}");
        assert!(profile.draw_batches < baseline.draw_batches, "{profile:?}");
        eprintln!(
            "Overscan shadow submission reduced {} candidate pixels to {submitted} and {} draw batches to {}",
            baseline.shadow_candidate_pixels, baseline.draw_batches, profile.draw_batches
        );
        parity::compare("overscan shadow occlusion", &CpuRenderer::new().render(&occluded, 1.0), &actual);
    });
}

#[test]
fn distant_chunk_edits_preserve_retained_pixels_between_strips() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let size = Size::new(128.0, 128.0);
        let chunk = |area, color| ChunkRef::new(Arc::from([Part::item(Item::Quad(fixtures::quad(area, 0.0, color)))]));
        let middle = chunk(Rect::new(3.0, 3.0, 122.0, 122.0), rgb(0x2563eb));
        let scene = |color| {
            FrameScene::from_chunks(
                size,
                Color::WHITE,
                Arc::from([chunk(Rect::new(0.0, 0.0, 2.0, 2.0), color), middle.clone(), chunk(Rect::new(126.0, 126.0, 2.0, 2.0), color)]),
                ScrollPlacements::default(),
            )
        };
        let sample = |revision| Some(PaintSample { revision, sampled_at: Duration::ZERO });
        metal.capture(&scene(Color::BLACK), 1.0, sample(0));
        let changed = scene(rgb(0xdc2626));
        let (actual, frame) = metal.capture(&changed, 1.0, sample(1));
        assert!(frame.profile.partial_raster, "{:?}", frame.profile);
        assert!(frame.profile.damage_area_ratio < 0.01, "{:?}", frame.profile);
        exact(&CpuRenderer::new().render(&changed, 1.0), &actual);
    });
}

#[test]
fn scheduled_chunks_reuse_across_damage_and_preserve_overlap_when_reordered() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let mut cpu = CpuRenderer::new();
        let at = Rect::new(15.0, 20.0, 24.0, 24.0);
        let source = NodeId::default();
        let outer = ChunkRef::new(Arc::from([
            Part::item(Item::PushClip { source, rect: Rect::new(8.25, 8.5, 59.0, 58.0), radius: [9.0; 4] }),
            Part::item(Item::Quad(fixtures::quad(Rect::new(8.0, 8.0, 59.0, 58.0), 0.0, rgb(0x2563eb)))),
            Part::item(Item::PopClip),
        ]));
        let first = ChunkRef::new(Arc::from([
            Part::item(Item::Shadow(Shadow { source, rect: at, radius: [3.0; 4], color: Color::BLACK, blur: 6.0 })),
            Part::item(Item::Quad(fixtures::quad(at, 3.0, rgb(0xdc2626)))),
        ]));
        let edit = |revision, color| {
            ChunkRef::retained(
                first.chunk.id,
                revision,
                Arc::from([
                    Part::item(Item::Shadow(Shadow { source, rect: at, radius: [3.0; 4], color: Color::BLACK, blur: 6.0 })),
                    Part::item(Item::Quad(fixtures::quad(at, 3.0, color))),
                ]),
            )
        };
        let overlay = ChunkRef::new(Arc::from([Part::item(Item::Quad(fixtures::quad(
            Rect::new(28.0, 18.0, 23.0, 21.0),
            4.0,
            Color::WHITE.multiply_alpha(0.5),
        )))]));
        let changed = edit(1, rgb(0x15803d));
        let third = edit(2, rgb(0x9d174d));
        let scenes = [
            ([outer.clone(), first.clone(), overlay.clone()], (0, 3), false),
            ([outer.clone(), changed, overlay.clone()], (2, 1), true),
            ([outer.clone(), third.clone(), overlay.clone()], (2, 1), true),
            ([outer.clone(), third.clone(), overlay.clone()], (3, 0), true),
            ([outer, overlay, third], (3, 0), true),
        ];
        for (revision, (chunks, work, partial)) in scenes.into_iter().enumerate() {
            let list = FrameScene::from_chunks(Size::new(140.0, 100.0), Color::WHITE, Arc::from(chunks), ScrollPlacements::default());
            let sample = PaintSample { revision: revision as u64, sampled_at: Duration::ZERO };
            let (actual, frame) = metal.capture(&list, 1.0, Some(sample));
            assert_eq!((frame.profile.scheduled_chunks_reused, frame.profile.scheduled_chunks_built), work);
            assert_eq!(frame.profile.partial_raster, partial);
            if revision != 0 {
                assert_eq!(frame.profile.instance_buffer_allocations, 0);
            }
            if work.1 == 0 {
                // The arena receives only the pass globals, even when chunk ranks change.
                assert_eq!(frame.profile.instance_upload_bytes, size_of::<[f32; 4]>() as u64);
            }
            parity::compare("scheduled chunk order and damage", &cpu.render(&list, 1.0), &actual);
        }
    });
}

#[test]
fn a_chunk_edit_uploads_only_its_payload_while_the_previous_frame_is_in_flight() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let mut chunks = (0..200)
            .map(|i| {
                let rect = Rect::new((i % 20) as f32 * 5.0, (i / 20) as f32 * 5.0, 4.0, 4.0);
                ChunkRef::new(Arc::from([Part::item(Item::Quad(fixtures::quad(rect, 0.0, Color::BLACK)))]))
            })
            .collect::<Vec<_>>();
        let list = |chunks| FrameScene::from_chunks(Size::new(100.0, 50.0), Color::WHITE, chunks, ScrollPlacements::default());
        let first = list(Arc::from(chunks.as_slice()));
        let original = &chunks[3].chunk;
        chunks[3] = ChunkRef::retained(
            original.id,
            1,
            Arc::from([Part::item(Item::Quad(fixtures::quad(Rect::new(15.0, 0.0, 4.0, 4.0), 0.0, Color::WHITE)))]),
        );
        let edited = list(chunks.into());
        let gate = metal.device.newSharedEvent().expect("Metal shared event");
        struct SignalOnDrop<'a>(&'a ProtocolObject<dyn MTLSharedEvent>);
        impl Drop for SignalOnDrop<'_> {
            fn drop(&mut self) {
                self.0.setSignaledValue(1);
            }
        }
        let unblock = SignalOnDrop(&gate);
        let command = metal.queue.commandBuffer().expect("Metal first frame");
        command.encodeWaitForEvent_value(ProtocolObject::from_ref(&*gate), 1);
        let (read_first, first_frame) = metal.record_readback(command.clone(), None, &first, 1.0, None);
        command.commit();

        let command = metal.queue.commandBuffer().expect("Metal edited frame");
        let (read_edited, edited_frame) = metal.record_readback(command.clone(), None, &edited, 1.0, None);
        command.commit();
        drop(unblock);

        assert_eq!(read_first().pixel(16, 1), Some([0, 0, 0, 255]));
        let picture = read_edited();
        assert_eq!(picture.pixel(16, 1), Some([255, 255, 255, 255]));
        assert_eq!(picture.pixel(21, 1), Some([0, 0, 0, 255]));
        let first = first_frame.profile;
        let edit = edited_frame.profile;
        assert_eq!((edit.scheduled_chunks_reused, edit.scheduled_chunks_built), (199, 1));
        assert_eq!(edit.instance_buffer_allocations, 0);
        let globals = size_of::<[f32; 4]>() as u64;
        assert!(edit.instance_upload_bytes > globals);
        assert_eq!(first.instance_upload_bytes - globals, 200 * (edit.instance_upload_bytes - globals));
        eprintln!(
            "200 chunks: initial {} B, one edit {} B across the pool and frame globals",
            first.instance_upload_bytes, edit.instance_upload_bytes
        );
    });
}

#[test]
fn a_small_chunk_insertion_keeps_damage_local_and_preserves_unchanged_uploads() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let size = Size::new(128.0, 128.0);
        let large =
            ChunkRef::new(Arc::from([Part::item(Item::Quad(fixtures::quad(Rect::new(4.0, 4.0, 120.0, 120.0), 0.0, Color::BLACK)))]));
        let middle =
            ChunkRef::new(Arc::from([Part::item(Item::Quad(fixtures::quad(Rect::new(45.0, 50.0, 38.0, 32.0), 1.0, rgb(0x228822))))]))
                .translated(7, Vec2::new(8.0, 0.0));
        let sample = Some(PaintSample { revision: 1, sampled_at: Duration::ZERO });
        let mut scene =
            FrameScene::from_chunks(size, Color::WHITE, Arc::from([large.clone(), middle.clone()]), ScrollPlacements::default());
        let (first, _) = metal.capture(&scene, 1.0, sample);
        let (unchanged, frame) = metal.capture(&scene, 1.0, sample);
        assert!(frame.profile.retained_prepare);
        assert_eq!(frame.profile.instance_upload_bytes, 0);
        exact(&first, &unchanged);

        let inserted = ChunkRef::new(Arc::from([Part::item(Item::Quad(fixtures::quad(Rect::new(0.0, 0.0, 2.0, 2.0), 0.0, Color::BLACK)))]));
        scene.chunks = Arc::from([inserted, large, middle]);
        let (edited, frame) = metal.capture(&scene, 1.0, sample);
        assert!(frame.profile.partial_raster);
        assert!(frame.profile.damage_area_ratio < 0.01);
        assert_eq!(frame.profile.scheduled_chunks_built, 1);
        exact(&CpuRenderer::new().render(&scene, 1.0), &edited);
    });
}

fn material_program() -> PaintProgram {
    octara::ShaderMaterial::new(octara_shader_macros::octara_shader!(
        material,
        "fn material(input: MaterialInput) -> vec4f { return input.params; }"
    ))
    .into()
}

#[test]
fn ahead_of_time_material_composites_and_reports_success() {
    check_material(material_program());
}

#[cfg(feature = "wgpu")]
#[test]
fn one_custom_pass_descriptor_renders_the_same_pixels_on_metal_and_wgpu() {
    use octara::{CustomPass, CustomPassMode, PaintFallback};
    use octara_render::gpu::WgpuPassEncoder;
    use octara_render::wgpu;
    use octara_render_metal::MetalPassEncoder;

    autoreleasepool(|_| {
        let (Some(mut metal), Some(mut portable)) = (Metal::new(), wgpu_or_skip()) else { return };
        let program = CustomPass::new(CustomPassMode::Retained)
            .with_backend(MetalPassEncoder::new(|context| {
                let [red, green, blue, alpha] = context.input.params.map(f64::from);
                let pass = MTLRenderPassDescriptor::renderPassDescriptor();
                // Color slot zero is always present in a Metal render-pass descriptor.
                let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
                color.setTexture(Some(context.target));
                color.setLoadAction(MTLLoadAction::Clear);
                color.setStoreAction(MTLStoreAction::Store);
                color.setClearColor(MTLClearColor { red, green, blue, alpha });
                context.command_buffer.renderCommandEncoderWithDescriptor(&pass).ok_or(PaintFallback::EncodingFailed)?.endEncoding();
                Ok(())
            }))
            .with_backend(WgpuPassEncoder::new(|context| {
                let [r, g, b, a] = context.input.params.map(f64::from);
                drop(context.begin_render_pass(
                    "author clear",
                    &wgpu::RenderPassDescriptor {
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: context.target,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }), store: wgpu::StoreOp::Store },
                        })],
                        ..Default::default()
                    },
                ));
            }));
        let scene = fixtures::list(
            (48.0, 32.0),
            Color::BLACK,
            [Item::Custom(CustomPaint {
                fallback: fixtures::quad(Rect::new(5.0, 4.0, 24.0, 20.0), 4.0, Color::BLACK),
                program: program.into(),
                mount: Default::default(),
                exiting: false,
                input: [0.3, 0.05, 0.9, 1.0].into(),
                opacity: 0.75,
            })],
        );
        let sample = Some(PaintSample { revision: 1, sampled_at: Duration::ZERO });
        let (native, frame) = metal.capture(&scene, 1.0, sample);
        assert_eq!(frame.receipts[0].outcome, PaintOutcome::Rendered);
        let portable = portable.paint_with_receipts(&scene, 1.0, sample).unwrap();
        assert_eq!(portable.effects[0].outcome, PaintOutcome::Rendered);
        parity::compare("dual backend custom pass", &native, &portable.picture);
    });
}

#[test]
fn animated_material_dirties_only_its_bounds() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let material = octara::ShaderMaterial::new(octara_shader_macros::octara_shader!(
            material,
            "fn material(input: MaterialInput) -> vec4f { return vec4f(1.0, 0.0, 0.0, input.time); }"
        ))
        .animated();
        let list = fixtures::list(
            (96.0, 72.0),
            Color::BLACK,
            [Item::Custom(CustomPaint {
                fallback: fixtures::quad(Rect::new(8.0, 8.0, 16.0, 16.0), 0.0, Color::BLACK),
                program: material.into(),
                mount: Default::default(),
                exiting: false,
                input: Default::default(),
                opacity: 1.0,
            })],
        );
        let sample = |revision, millis| Some(PaintSample { revision, sampled_at: Duration::from_millis(millis) });
        let (first, _) = metal.capture(&list, 1.0, sample(1, 125));
        let (second, second_frame) = metal.capture(&list, 1.0, sample(2, 500));
        assert!(second_frame.profile.partial_raster, "{:?}", second_frame.profile);
        assert!(second_frame.profile.damage_area_ratio < 0.1);
        assert_eq!(second_frame.receipts[0].outcome, PaintOutcome::Rendered);
        assert!(first.pixel(16, 16).unwrap()[0] < second.pixel(16, 16).unwrap()[0]);
        assert_eq!(first.pixel(31, 31), second.pixel(31, 31));
        let reference = CpuRenderer::new().paint_with_receipts(&list, 1.0, sample(2, 500)).unwrap();
        assert!(matches!(reference.effects[0].outcome, PaintOutcome::Fallback { .. }));
        assert_eq!(reference.picture.pixel(16, 16), Some([0, 0, 0, 255]));
    });
}

fn check_material(program: PaintProgram) {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let list = fixtures::list(
            (32.0, 32.0),
            Color::TRANSPARENT,
            [Item::Custom(CustomPaint {
                fallback: fixtures::quad(Rect::new(4.0, 4.0, 24.0, 24.0), 6.0, Color::BLACK),
                program,
                mount: Default::default(),
                exiting: false,
                input: [0.0, 1.0, 0.0, 1.0].into(),
                opacity: 1.0,
            })],
        );
        for revision in [1, 2] {
            let sample = PaintSample { revision, sampled_at: Duration::ZERO };
            let (pixels, frame) = metal.capture(&list, 1.0, Some(sample));
            assert_eq!(frame.receipts.len(), 1);
            assert_eq!(frame.receipts[0].outcome, PaintOutcome::Rendered, "revision {revision}");
            assert_eq!(frame.profile.material_batches, u32::from(revision == 1), "revision {revision}");
            assert_eq!(pixels.pixel(16, 16), Some([0, 255, 0, 255]));
            assert_eq!(pixels.pixel(4, 4), Some([0; 4]));
        }
    });
}

#[test]
fn crossfade_pins_the_host_accepted_source_for_the_run() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let sample = |revision| PaintSample { revision, sampled_at: Duration::from_millis(revision) };
        let settled = TransitionPaint {
            source: NodeId::default(),
            mount: PaintMount::default(),
            run: PaintMount::default(),
            revision: 0,
            program: octara::TransitionEffect::Crossfade.into(),
            progress: 1.0,
            opacity: 1.0,
        };
        let scene = |paint, rect, color| {
            fixtures::list(
                (32.0, 24.0),
                Color::BLACK,
                [Item::PushTransition(paint), Item::Quad(fixtures::quad(rect, 0.0, color)), Item::PopLayer],
            )
        };
        let old_rect = Rect::new(4.0, 4.0, 16.0, 16.0);
        let new_rect = Rect::new(8.0, 4.0, 16.0, 16.0);
        let seed = scene(settled.clone(), old_rect, rgb(0xff0000));
        let (pixels, frame) = metal.capture(&seed, 1.0, Some(sample(10)));
        assert_eq!(pixels.pixel(12, 12), Some([255, 0, 0, 255]));
        assert!(frame.receipts.is_empty());
        metal.renderer.accept_presentation(frame.presentation);

        // Submission alone does not publish the alternate source.
        let discarded = scene(settled.clone(), old_rect, rgb(0x00ff00));
        let (pixels, frame) = metal.capture(&discarded, 1.0, Some(sample(11)));
        assert_eq!(pixels.pixel(12, 12), Some([0, 255, 0, 255]));
        drop(frame.presentation);

        let active = TransitionPaint { run: PaintMount::default(), revision: 1, progress: 0.5, ..settled };
        let outcome = PaintReceipt { source: active.source, outcome: PaintOutcome::Transition { old: sample(10) } };
        let (pixels, frame) = metal.capture(&scene(active.clone(), new_rect, rgb(0x0000ff)), 1.0, Some(sample(20)));
        assert_eq!(frame.receipts, [outcome]);
        assert_eq!(pixels.pixel(12, 12), Some([188, 0, 188, 255]));
        assert_eq!(pixels.pixel(6, 12), Some([188, 0, 0, 255]));
        assert_eq!(pixels.pixel(22, 12), Some([0, 0, 188, 255]));
        metal.renderer.accept_presentation(frame.presentation);

        let active = TransitionPaint { progress: 0.75, ..active };
        let (pixels, frame) = metal.capture(&scene(active, new_rect, rgb(0x0000ff)), 1.0, Some(sample(21)));
        assert_eq!(frame.receipts, [outcome]);
        assert_eq!(pixels.pixel(12, 12), Some([137, 0, 225, 255]));
    });
}

fn damage_sidebar() -> Part {
    let source = NodeId::default();
    Part::Group(Arc::from([
        Part::item(Item::PushClip { source, rect: Rect::new(0.0, 0.0, 260.0, 1440.0), radius: [0.0; 4] }),
        Part::Chunk(
            ChunkRef::new(Arc::from([Part::item(Item::Quad(fixtures::quad(Rect::new(24.0, 88.0, 130.0, 14.0), 0.0, Color::WHITE)))]))
                .attached(19, source)
                .with_scrollbars(Vec2::default()),
        ),
        Part::item(Item::PopClip),
    ]))
}

fn damage_chunks(sidebar: &Part, caret: bool, hover: bool) -> Arc<[ChunkRef]> {
    let row =
        Part::item(Item::Quad(fixtures::quad(Rect::new(414.0, 68.0, 120.0, 20.0), 0.0, if hover { Color::WHITE } else { Color::BLACK })));
    let caret = caret.then(|| Part::item(Item::Quad(fixtures::quad(Rect::new(502.0, 58.0, 1.0, 13.0), 0.0, Color::WHITE))));
    Arc::from([ChunkRef::new([sidebar.clone(), row].into_iter().chain(caret).collect())])
}

fn damage_scene(chunks: Arc<[ChunkRef]>, offset: f32) -> FrameScene {
    let source = NodeId::default();
    let mut scrolls = ScrollPlacements::default();
    scrolls.set(source, Some(ScrollPlacement { offset: Vec2::new(0.0, offset), scrollbars: [None, None] }));
    FrameScene::from_chunks(Size::new(2560.0, 1440.0), Color::BLACK, chunks, scrolls)
}

fn exact(reference: &Picture, actual: &Picture) {
    assert_eq!((reference.width(), reference.height()), (actual.width(), actual.height()));
    if let Some((index, (a, b))) =
        reference.rgba().as_chunks::<4>().0.iter().zip(actual.rgba().as_chunks::<4>().0).enumerate().find(|(_, (a, b))| a != b)
    {
        let width = reference.width() as usize;
        panic!("pixel at ({}, {}): expected {a:?}, got {b:?}", index % width, index / width);
    }
}

#[cfg(feature = "wgpu")]
fn wgpu_or_skip() -> Option<octara_render::WgpuRenderer> {
    let renderer = octara_render::WgpuRenderer::new();
    if renderer.is_none() {
        assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a wgpu adapter is required");
        eprintln!("no wgpu adapter: skipped");
    }
    renderer
}
