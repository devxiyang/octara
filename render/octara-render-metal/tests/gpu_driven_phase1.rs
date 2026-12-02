#![cfg(any(target_os = "macos", target_os = "ios"))]

use objc2_core_foundation::{CFBoolean, CFDictionary, CFRetained, CFType};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetIOSurface, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferMetalCompatibilityKey, kCVPixelFormatType_32BGRA, kCVReturnSuccess,
};
use objc2_metal::*;
use octara_model::paint::Image;
use octara_render::{
    abi::*,
    pages::{GpuScene, SceneTexture},
};
use octara_render_metal::{FrameParameters, GpuContext, Readback, WindowGpuState, capture, external_texture_from_iosurface};
use std::ptr::{self, NonNull};
use std::sync::Arc;

fn context() -> Option<Arc<GpuContext>> {
    match GpuContext::system_default() {
        Ok(context) => Some(context),
        Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => None,
        Err(error) => panic!("{error}"),
    }
}

fn pixel(readback: &Readback, x: usize, y: usize) -> [u8; 4] {
    let offset = (y * readback.width as usize + x) * 4;
    readback.rgba[offset..offset + 4].try_into().unwrap()
}

fn primitive(kind: PrimKind, payload: impl Into<PrimPayload>) -> (PrimHeader, PrimPayload) {
    (PrimHeader::new(kind, 0, 0, 0), payload.into())
}

fn solid(rect: [f32; 4], rgba: [u8; 4]) -> (PrimHeader, PrimPayload) {
    primitive(PrimKind::SolidOpaque, SolidPayload { rect, color: u32::from_le_bytes(rgba), ..SolidPayload::default() })
}

#[test]
fn a_hundred_distinct_textures_use_one_draw() {
    objc2::rc::autoreleasepool(|_| {
        let Some(context) = context() else { return };
        let mut scene = GpuScene::new();
        let mut quads = Vec::new();
        let colors = (0..100).map(|i| [i * 2, 255 - i * 2, 40, 255]).collect::<Vec<_>>();
        for (index, &rgba) in colors.iter().enumerate() {
            let x = index as f32 * 2.0;
            scene.textures.push(SceneTexture::Pixels(Image::rgba(1, 1, rgba).sample()));
            quads.push(primitive(
                PrimKind::SolidOpaque,
                SolidPayload { rect: [x, 0.0, x + 2.0, 4.0], color: u32::MAX, texture: index as u32, ..SolidPayload::default() },
            ));
        }
        for page in quads.chunks(PRIMS_PER_PAGE) {
            scene.alloc_page(0, 0, [0.0, 0.0, 200.0, 4.0], page).unwrap();
        }
        let pixels = capture(context, &scene, 200, 4, 1.0, 0.0).unwrap();
        assert_eq!(pixels.feedback.indirect_draw_count, 1);
        assert_eq!(pixels.feedback.visible_opaque_count, 100);
        for (index, color) in colors.into_iter().enumerate() {
            let actual = pixel(&pixels, index * 2 + 1, 2);
            assert!(actual.into_iter().zip(color).all(|(a, b)| a.abs_diff(b) <= 1), "Texture {index}: expected {color:?}, got {actual:?}");
        }
    });
}

#[test]
fn a_bindless_iosurface_samples_the_producers_storage() {
    objc2::rc::autoreleasepool(|_| {
        let Some(context) = context() else { return };
        let surface_properties = CFDictionary::<CFType, CFType>::empty();
        // SAFETY: Core Video supplies these two process-lifetime keys.
        let keys = unsafe { [kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey] };
        let attributes = CFDictionary::from_slices(&keys, [&*surface_properties as &CFType, CFBoolean::new(true)].as_slice());
        let mut raw = ptr::null_mut();
        // SAFETY: Core Video writes its retained result to the provided initialized out parameter.
        let status =
            unsafe { CVPixelBufferCreate(None, 4, 4, kCVPixelFormatType_32BGRA, Some(attributes.as_opaque()), NonNull::from(&mut raw)) };
        assert_eq!(status, kCVReturnSuccess);
        // SAFETY: A successful creation transfers the buffer's retained reference.
        let pixel_buffer: CFRetained<CVPixelBuffer> = unsafe { CFRetained::from_raw(NonNull::new(raw).unwrap()) };
        let surface = CVPixelBufferGetIOSurface(Some(&pixel_buffer)).unwrap();
        let format = MTLPixelFormat::BGRA8Unorm;
        let handle = external_texture_from_iosurface(context.device(), &surface, format).unwrap();
        let descriptor = unsafe { MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(format, 4, 4, false) };
        descriptor.setStorageMode(MTLStorageMode::Shared);
        descriptor.setUsage(MTLTextureUsage::ShaderRead);
        let producer = context.device().newTextureWithDescriptor_iosurface_plane(&descriptor, &surface, 0).unwrap();
        let region = MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: 4, height: 4, depth: 1 } };
        let bgra = [[255_u8, 255, 0, 255]; 16];
        // SAFETY: The initialized byte array holds all four rows of the region.
        unsafe { producer.replaceRegion_mipmapLevel_withBytes_bytesPerRow(region, 0, NonNull::from(&bgra).cast(), 16) };

        let mut scene = GpuScene::new();
        scene.textures.push(SceneTexture::External(handle));
        let rect = [0.0, 0.0, 4.0, 4.0];
        let quad = QuadPayload { rect, color: u32::MAX, texture: 0, ..QuadPayload::default() };
        scene.alloc_page(0, 0, rect, &[primitive(PrimKind::RoundedQuad, quad)]).unwrap();
        let readback = capture(context, &scene, 4, 4, 1.0, 0.0).unwrap();
        assert_eq!(pixel(&readback, 2, 2), [0, 255, 255, 255]);
    });
}

#[test]
fn cutout_survives_opaque_depth_and_allows_later_overlays() {
    objc2::rc::autoreleasepool(|_| {
        let Some(context) = context() else { return };
        let mut scene = GpuScene::new();
        scene.flags = SCENE_HAS_NATIVE_CUTOUT;
        let rect = [0.0, 0.0, 32.0, 24.0];
        let primitives = [
            solid(rect, [255, 0, 0, 255]),
            primitive(
                PrimKind::RoundedQuad,
                QuadPayload { rect: [4.0, 4.0, 28.0, 20.0], color: u32::from_le_bytes([0, 255, 0, 192]), ..QuadPayload::default() },
            ),
            primitive(
                PrimKind::NativeCutout,
                CutoutPayload { rect: [8.0, 4.0, 24.0, 20.0], radii: pack_half4([3.0; 4]), ..CutoutPayload::default() },
            ),
            primitive(
                PrimKind::RoundedQuad,
                QuadPayload {
                    rect: [16.0, 8.0, 30.0, 16.0],
                    color: u32::from_le_bytes([0, 0, 255, 255]),
                    radius_and_border: pack_half2([1.0, 0.0]),
                    ..QuadPayload::default()
                },
            ),
        ];
        scene.alloc_page(0, 0, rect, &primitives).unwrap();
        let pixels = capture(context, &scene, 32, 24, 1.0, 0.0).unwrap();
        assert_eq!(pixel(&pixels, 2, 2), [255, 0, 0, 255]);
        assert_eq!(pixel(&pixels, 12, 12), [0, 0, 0, 0]);
        assert_eq!(pixel(&pixels, 20, 12), [0, 0, 255, 255]);
        assert_ne!(pixel(&pixels, 8, 4), [0, 0, 0, 0], "The rounded corner keeps the painted background");
    });
}

#[test]
fn erf_shadows_decay_and_are_hidden_by_opaque_coverage() {
    objc2::rc::autoreleasepool(|_| {
        let Some(context) = context() else { return };
        let mut scene = GpuScene::new();
        let rect = [8.0, 8.0, 24.0, 24.0];
        let primitives = [
            primitive(
                PrimKind::AnalyticShadow,
                ShadowPayload {
                    rect,
                    color: u32::from_le_bytes([0, 0, 0, 255]),
                    radius_and_sigma: pack_half2([2.0, 2.0]),
                    ..ShadowPayload::default()
                },
            ),
            solid([13.0, 12.0, 20.0, 20.0], [255, 20, 0, 255]),
        ];
        scene.alloc_page(0, 0, [0.0, 0.0, 32.0, 32.0], &primitives).unwrap();
        let pixels = capture(context, &scene, 32, 32, 1.0, 0.0).unwrap();
        assert!(pixel(&pixels, 10, 16)[3] > 200);
        assert!(pixel(&pixels, 7, 16)[3] > pixel(&pixels, 5, 16)[3]);
        assert_eq!(pixel(&pixels, 1, 16), [0; 4]);
        assert_eq!(pixel(&pixels, 15, 16), [255, 20, 0, 255]);
    });
}

#[test]
fn windows_share_context_and_change_scale_without_scene_rebuild() {
    objc2::rc::autoreleasepool(|_| {
        let Some(context) = context() else { return };
        let mut first = WindowGpuState::new(context.clone()).unwrap();
        let second = WindowGpuState::new(GpuContext::system_default().unwrap()).unwrap();
        assert!(Arc::ptr_eq(first.context(), second.context()));
        let mut scene = GpuScene::new();
        let rect = [0.0, 0.0, 4.0, 4.0];
        scene.alloc_page(0, 0, rect, &[solid(rect, [60, 80, 100, 255])]).unwrap();
        first.update_scene(&scene).unwrap();
        let revision = first.scene_revision();
        let mut previous = 0;
        for (dimension, scale) in [(4, 1.0), (8, 2.0)] {
            let descriptor = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    MTLPixelFormat::RGBA8Unorm_sRGB,
                    dimension,
                    dimension,
                    false,
                )
            };
            descriptor.setUsage(MTLTextureUsage::RenderTarget);
            let target = context.device().newTextureWithDescriptor(&descriptor).unwrap();
            let command = context.queue().commandBuffer().unwrap();
            let stats = first.encode(&command, &target, FrameParameters { scale_factor: scale, ..FrameParameters::default() }).unwrap();
            assert!(!first.ready_for_frame());
            command.commit();
            command.waitUntilCompleted();
            assert_eq!(command.status(), MTLCommandBufferStatus::Completed);
            let (index, spatial, feedback) = first.completed_spatial().unwrap();
            assert_eq!(stats.frame_index, index);
            assert!(index > previous);
            assert_eq!(spatial[0].world_scale, [1.0, 1.0]);
            assert_eq!(feedback.visible_opaque_count, 1);
            assert_eq!(first.scene_revision(), revision);
            previous = index;
        }
        let picture = context.capture_picture(&scene, 10, 10, 2.0, 0.0).unwrap();
        assert_eq!(picture.pixel(4, 4), Some([60, 80, 100, 255]));
        assert_eq!(picture.pixel(9, 9), Some([0, 0, 0, 0]));
    });
}

#[test]
fn quadratic_curve_bands_render_even_odd_holes() {
    objc2::rc::autoreleasepool(|_| {
        let Some(context) = context() else { return };
        let mut scene = GpuScene::new();
        let contour = |bounds: [f32; 4]| {
            let [x0, y0, x1, y1] = bounds;
            let corners = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
            std::array::from_fn::<_, 4, _>(|index| {
                let start = corners[index];
                let end = corners[(index + 1) % 4];
                let control = [(start[0] + end[0]) * 0.5, (start[1] + end[1]) * 0.5];
                QuadraticBezier { start, control, end, ..QuadraticBezier::default() }
            })
        };
        let mut curves = contour([3.0, 3.0, 21.0, 21.0]).to_vec();
        curves.extend(contour([9.0, 9.0, 15.0, 15.0]));
        let range = scene.curves.append_curves(&curves, octara_render::curves::CURVE_FILL_EVEN_ODD).unwrap();
        let payload = CurvePayload {
            rect: range.bounds,
            color: u32::from_le_bytes([255, 255, 255, 255]),
            first_band: range.first_band,
            band_count: range.band_count,
            flags: range.flags,
        };
        scene.alloc_page(0, 0, range.bounds, &[primitive(PrimKind::AnalyticCurve, payload)]).unwrap();
        let pixels = capture(context, &scene, 24, 24, 1.0, 0.0).unwrap();
        assert_eq!(pixel(&pixels, 1, 1), [0, 0, 0, 0]);
        assert_eq!(pixel(&pixels, 7, 7), [255, 255, 255, 255]);
        assert_eq!(pixel(&pixels, 12, 12), [0, 0, 0, 0]);
    });
}
