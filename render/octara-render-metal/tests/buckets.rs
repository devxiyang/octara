//! GPU regression coverage for bucketed traversal, fragmented damage, and vector text.

#![cfg(any(target_os = "macos", all(target_os = "ios", target_abi = "sim")))]

#[allow(dead_code)]
#[path = "support/fixtures.rs"]
mod fixtures;

use objc2::{
    rc::{Retained, autoreleasepool},
    runtime::ProtocolObject,
};
use objc2_metal::*;
use octara_model::{
    capture::PaintSample,
    geometry::{Point, Rect, Size, Vec2},
    paint::{ChunkRef, FrameScene, Image, ImagePaint, Item, Part, Picture, Shadow},
    style::Transform3D,
    theme::{Color, rgb},
};
use octara_render::{CpuRenderer, FrameProfile, OutputColor};
use octara_render_metal::MetalRenderer;
use std::{sync::Arc, time::Duration};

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

    fn capture(&mut self, list: &FrameScene, scale: f32) -> Picture {
        self.capture_profile(list, scale).0
    }

    fn capture_profile(&mut self, list: &FrameScene, scale: f32) -> (Picture, FrameProfile) {
        self.capture_sample(list, scale, None)
    }

    fn capture_sample(&mut self, list: &FrameScene, scale: f32, sample: Option<PaintSample>) -> (Picture, FrameProfile) {
        let command = self.queue.commandBuffer().expect("Metal frame command buffer");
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
        let frame = self.renderer.encode(&command, &target, list, scale, OutputColor::SrgbStraight, sample).expect("encode Metal frame");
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
        command.commit();
        command.waitUntilCompleted();
        assert_eq!(command.status(), MTLCommandBufferStatus::Completed, "{:?}", command.error());
        let mut rgba = Vec::with_capacity(row_bytes * height);
        for y in 0..height {
            // SAFETY: The completed blit initialized the pixels in this retained buffer.
            let row = unsafe { std::slice::from_raw_parts(buffer.contents().cast::<u8>().as_ptr().add(y * pitch), row_bytes) };
            rgba.extend_from_slice(row);
        }
        (Picture::new(width as u32, height as u32, rgba).unwrap(), frame.profile)
    }
}

#[test]
fn fragmented_damage_bin_matches_full_metal_pixels() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let underlay = |color| Arc::from([Part::item(Item::Quad(fixtures::quad(Rect::new(2.0, 8.0, 264.0, 12.0), 0.0, color)))]);
        let marks = ChunkRef::new(
            (0..37)
                .map(|index| {
                    let y = if index % 2 == 0 { 10.0 } else { 35.0 };
                    let bounds = Rect::new(4.0 + 7.0 * index as f32, y, 4.0, 4.0);
                    Part::item(Item::Quad(fixtures::quad(bounds, 0.0, rgb(0x3279d4))))
                })
                .collect(),
        );
        let base = ChunkRef::new(underlay(rgb(0x675612)));
        let changed = ChunkRef::retained(base.chunk.id, 1, underlay(rgb(0x97372e)));
        let scene = |underlay| {
            FrameScene::from_chunks(Size::new(384.0, 192.0), Color::BLACK, Arc::from([underlay, marks.clone()]), Default::default())
        };
        let sample = |revision| Some(PaintSample { revision, sampled_at: Duration::ZERO });
        metal.capture_sample(&scene(base), 1.0, sample(1));
        let current = scene(changed);
        let (updated, profile) = metal.capture_sample(&current, 1.0, sample(2));
        assert!(profile.partial_raster, "{profile:?}");
        assert_eq!(profile.subgroup_compacted_batches, 0);
        let (full, _) = metal.capture_profile(&current, 1.0);
        assert_eq!(updated.rgba(), full.rgba());
    });
}

#[test]
fn analytic_text_stays_sharp_without_atlas_uploads_during_zoom_and_perspective() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let mut cpu = CpuRenderer::new();
        let mut atlas_capacity = None;
        let text = fixtures::glyphs("\u{FF21}\u{FF47}\u{FF2F}", Point::new(10.0, 20.0), 12.0, Color::WHITE);
        let scene = fixtures::list((55.0, 32.0), Color::TRANSPARENT, [text.clone()]);
        for scale in [3.5, 3.75, 4.25, 5.0, 5.75, 6.5, 7.25, 8.0] {
            let (actual, profile) = metal.capture_profile(&scene, scale);
            let expected = cpu.render(&scene, scale);
            assert_ink(&actual, &expected, 1, 0.02, &format!("{scale}x"));
            match atlas_capacity {
                Some(bytes) => {
                    assert_eq!(profile.atlas_upload_bytes, 0, "the outline must be shared at {scale}x");
                    assert_eq!(profile.atlas_resident_bytes, bytes);
                }
                None => {
                    assert!(profile.atlas_upload_bytes > 0, "the first frame uploads the retained outlines");
                    eprintln!(
                        "Metal vector text first upload: {} bytes, {} bytes resident",
                        profile.atlas_upload_bytes, profile.atlas_resident_bytes
                    );
                    atlas_capacity = Some(profile.atlas_resident_bytes);
                }
            }
        }
        for (zoom, tilt) in [(3.5, 18.0), (5.25, 23.0), (8.0, 29.0)] {
            let transform = Transform3D::default().scale(zoom, zoom, 1.0).perspective(480.0).translate(136.0, 83.0, 0.0).rotate_y(tilt);
            let projected = fixtures::list(
                (288.0, 176.0),
                Color::TRANSPARENT,
                [
                    Item::PushTransform { source: Default::default(), rect: Rect::new(0.0, 0.0, 50.0, 28.0), transform },
                    text.clone(),
                    Item::PopLayer,
                ],
            );
            let (actual, profile) = metal.capture_profile(&projected, 1.0);
            let expected = cpu.render(&projected, 6.0);
            assert_ink(&actual, &expected, 6, 0.08, &format!("{zoom}x, {tilt} degrees"));
            assert_eq!(profile.atlas_upload_bytes, 0, "perspective must reuse the same outlines");
            assert_eq!(Some(profile.atlas_resident_bytes), atlas_capacity);
        }
    });
}

fn assert_ink(actual: &Picture, expected: &Picture, samples: usize, tolerance: f64, case: &str) {
    let width = actual.width() as usize;
    let stride = width * samples;
    assert_eq!((expected.width() as usize, expected.height() as usize), (stride, actual.height() as usize * samples));
    let pixels = expected.rgba();
    let mut error = 0;
    let mut ink = 0;
    for (index, pixel) in actual.rgba().as_chunks::<4>().0.iter().enumerate() {
        let x = index % width * samples;
        let y = index / width * samples;
        let mut sum = 0;
        for dy in 0..samples {
            for dx in 0..samples {
                sum += usize::from(pixels[((y + dy) * stride + x + dx) * 4 + 3]);
            }
        }
        let area = samples * samples;
        let reference = (sum + area / 2) / area;
        error += reference.abs_diff(usize::from(pixel[3]));
        ink += reference;
    }
    assert!(ink > 10_000, "the reference must contain legible text");
    let relative = error as f64 / ink as f64;
    assert!(relative <= tolerance, "{case}: glyph coverage error {relative:.4}");
    eprintln!("Metal vector text {case}: {:.2}% relative coverage error", 100.0 * relative);
}

#[test]
fn homogeneous_runs_preserve_every_pixel_in_painter_order() {
    autoreleasepool(|_| {
        let Some(mut metal) = Metal::new() else { return };
        let rect = Rect::new(6.0, 4.0, 22.0, 18.0);
        let quad = Item::Quad(fixtures::quad(rect, 1.0, rgb(0x3580c0).multiply_alpha(0.6)));
        let glyph = fixtures::glyphs("\u{FF21}\u{FF22}", Point::new(3.0, 14.0), 9.0, Color::WHITE);
        let image = Item::Image(ImagePaint {
            source: Default::default(),
            image: Image::rgba(1, 1, [224, 31, 12, 177]).sample(),
            rect,
            bounds: rect,
            radius: [2.0; 4],
            opacity: 0.7,
        });
        let shadow =
            Item::Shadow(Shadow { source: Default::default(), rect, radius: [1.0; 4], color: Color::BLACK.multiply_alpha(0.5), blur: 3.0 });
        let items: Arc<[_]> = [shadow.clone(), quad.clone(), quad.clone(), glyph.clone(), image.clone(), shadow, image, glyph, quad].into();
        let frame = |parts| FrameScene::new(Size::new(40.0, 30.0), Color::WHITE, parts);
        let offset = Vec2::new(2.5, 1.0);
        let fade = 0.83;
        let separate = frame(items.iter().cloned().map(|item| Part::placed_item(item, offset, fade)).collect());
        let bucketed = frame(vec![Part::drawing(items, offset, fade)]);
        assert_eq!(separate.items(), bucketed.items());
        for scale in [1.0, 2.0] {
            let reference = metal.capture(&separate, scale);
            let optimized = metal.capture(&bucketed, scale);
            assert_eq!(reference.rgba(), optimized.rgba());
        }
        eprintln!("Metal bucket parity: 0 differing RGBA bytes at 1x and 2x");
    });
}
