#![cfg(any(target_os = "macos", target_os = "ios"))]

use objc2_core_foundation::{CFBoolean, CFDictionary, CFRetained, CFType};
use objc2_core_video::*;
use objc2_metal::*;
use octara_core::model::image::{CoreVideoFrame, ExternalTextureHandle, ExternalTextureKind, Image};
use octara_render::frame::pack_half4;
use octara_render::frame::{
    assets::{AssetResolver, CpuAssetResolver, FrameAssets, ImageBindingSource},
    *,
};
use octara_render_metal::{GpuContext, MetalFrameSession, SubmitBackend};
use std::{
    ffi::c_void,
    ptr::{self, NonNull},
    sync::Arc,
};

fn context() -> Option<Arc<GpuContext>> {
    match GpuContext::system_default_frame() {
        Ok(context) => Some(context),
        Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => None,
        Err(error) => panic!("{error}"),
    }
}

#[test]
fn gpu_mipmaps_do_not_filter_rgb_from_transparent_texels() {
    let Some(context) = context() else { return };
    let mut assets = CpuAssetResolver::default();
    let make_checker = |color, transparent| {
        let texels: Vec<_> =
            (0..16).flat_map(|row| (0..16).flat_map(move |column| if (row + column) % 2 == 0 { color } else { transparent })).collect();
        ImageBindingSource::Pixels(Image::rgba(16, 16, texels).sample())
    };
    let mut writer = RamFrameWriter::new([8.0, 4.0], 1.0);
    writer.push_transform(Transform2D::IDENTITY).unwrap();
    for (rect, image) in [
        ([0.0, 0.0, 4.0, 4.0], make_checker([255, 0, 0, 255], [0, 255, 0, 0])),
        ([4.0, 0.0, 8.0, 4.0], make_checker([0, 0, 255, 255], [255, 0, 0, 0])),
    ] {
        let texture_slot = assets.resolve_image(&image).unwrap().unwrap();
        let draw = DrawItem::new(
            rect,
            CLIP_ROOT,
            0,
            pack_half4([1.0, 1.0, 1.0, 1.0]),
            DrawPayload::Image(ImageDraw { texture_slot, uv_max: [1.0; 2], ..Default::default() }),
        );
        writer.push_draw(draw).unwrap();
    }
    writer.push_pass_op(PassOp::DrawSpan(0..2)).unwrap();
    let frame = writer.finish().unwrap();
    let assets = assets.finish();

    let backend = context.submit_backend();
    let result = MetalFrameSession::new(context).unwrap().capture(frame.view(), &assets).unwrap();
    let [r, g, b, a] = result.pixel(1, 1).unwrap();
    assert!(r > 250 && g < 4 && b < 4 && a.abs_diff(128) < 4, "{r} {g} {b} {a}");
    let [r, g, b, a] = result.pixel(5, 1).unwrap();
    assert!(b > 250 && g < 4 && r < 4 && a.abs_diff(128) < 4, "{r} {g} {b} {a}");

    if backend == SubmitBackend::Metal4 {
        let baseline = GpuContext::system_default_frame_with_backend(SubmitBackend::Metal3).unwrap();
        let pixels = MetalFrameSession::new(baseline).unwrap().capture(frame.view(), &assets).unwrap();
        assert_eq!(pixels.rgba(), result.rgba());
    }
}

#[test]
fn direct_frame_samples_nv12_and_p010_from_their_iosurfaces() {
    objc2::rc::autoreleasepool(|_| {
        let context = match GpuContext::system_default_frame() {
            Ok(context) => context,
            Err(error) if error.diagnostic().is_some() && std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => return,
            Err(error) => panic!("{error}"),
        };
        let device_assets = context.frame_assets(1);
        let mut session = MetalFrameSession::new(context).unwrap();
        for (ten_bit, yuv, channel) in [(false, [63, 102, 240], 0), (true, [32, 240, 118], 2)] {
            let mut resolver = device_assets.begin_sync().unwrap();
            let texture_slot = resolver.resolve_image(&ImageBindingSource::External(pixels(ten_bit, yuv))).unwrap().unwrap();
            let prepared = resolver.finish();
            let mut writer = RamFrameWriter::new([8.0; 2], 1.0);
            writer.push_transform(Transform2D::IDENTITY).unwrap();
            writer
                .push_draw(DrawItem::new(
                    [0.0, 0.0, 8.0, 8.0],
                    CLIP_ROOT,
                    0,
                    pack_half4([1.0, 1.0, 1.0, 1.0]),
                    DrawPayload::Image(ImageDraw { texture_slot, uv_max: [1.0; 2], ..ImageDraw::default() }),
                ))
                .unwrap();
            writer
                .push_draw(DrawItem::new([4.0, 0.0, 8.0, 8.0], CLIP_ROOT, 0, [0; 2], DrawPayload::Cutout(CutoutDraw::default())))
                .unwrap();
            writer.push_pass_op(PassOp::DrawSpan(0..2)).unwrap();
            let frame = writer.finish().unwrap();
            let picture = session.capture_prepared(frame.view(), prepared).unwrap();
            let rgba = picture.pixel(2, 2).unwrap();
            assert!(rgba[channel] > 235 && rgba[(channel + 1) % 3] < 35 && rgba[(channel + 2) % 3] < 35 && rgba[3] == 255, "{rgba:?}");
            assert_eq!(picture.pixel(6, 2), Some([0; 4]));
        }
    });
}

#[test]
fn float_target_receives_linear_display_p3() {
    let Some(context) = context() else { return };
    let mut writer = RamFrameWriter::new([1.0; 2], 1.0);
    writer.push_transform(Transform2D::IDENTITY).unwrap();
    writer
        .push_draw(DrawItem::new(
            [0.0, 0.0, 1.0, 1.0],
            CLIP_ROOT,
            0,
            pack_half4([1.0, 0.0, 0.0, 1.0]),
            DrawPayload::Quad(QuadDraw::default()),
        ))
        .unwrap();
    writer.push_pass_op(PassOp::DrawSpan(0..1)).unwrap();
    let frame = writer.finish().unwrap();
    let mut window = MetalFrameSession::new(context.clone()).unwrap();
    let texture = shared_render_target(&context, MTLPixelFormat::RGBA16Float, 1);
    window.encode_offscreen(&texture, frame.view(), &FrameAssets::default()).unwrap();
    window.submit_offscreen().unwrap();
    window.wait_for_frame().unwrap();
    let mut rgba = [0u16; 4];
    // SAFETY: The shared one-pixel target has retired and RGBA16Float writes eight bytes.
    unsafe { texture.getBytes_bytesPerRow_fromRegion_mipmapLevel(NonNull::from(&mut rgba).cast(), 8, region(1), 0) };
    for (value, expected) in rgba.into_iter().map(positive_half).zip([0.8226, 0.0332, 0.0171, 1.0]) {
        assert!((value - expected).abs() < 0.001, "{value} != {expected}");
    }
}

fn positive_half(bits: u16) -> f32 {
    let exponent = i32::from(bits >> 10) - 15;
    let mantissa = 1.0 + f32::from(bits & 1023) / 1024.0;
    mantissa * 2.0f32.powi(exponent)
}

fn region(size: usize) -> MTLRegion {
    MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: size, height: size, depth: 1 } }
}

fn shared_render_target(
    context: &GpuContext,
    format: MTLPixelFormat,
    size: usize,
) -> objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn MTLTexture>> {
    // SAFETY: The initialized descriptor describes a 2D, nonempty color target.
    let descriptor = unsafe { MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(format, size, size, false) };
    descriptor.setStorageMode(MTLStorageMode::Shared);
    descriptor.setUsage(MTLTextureUsage::RenderTarget);
    context.device().newTextureWithDescriptor(&descriptor).unwrap()
}

fn pixels(ten_bit: bool, [luma, cb, cr]: [u8; 3]) -> ExternalTextureHandle {
    let surface_properties = CFDictionary::<CFType, CFType>::empty();
    // SAFETY: Core Video exports static references to these attribute keys.
    let keys = unsafe { [kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey] };
    let attrs = CFDictionary::from_slices(&keys, [&*surface_properties as &CFType, CFBoolean::new(true)].as_slice());
    let format = if ten_bit { kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange } else { kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange };
    let mut raw = ptr::null_mut();
    // SAFETY: Core Video writes a retained result to the provided output slot.
    let status = unsafe { CVPixelBufferCreate(None, 4, 4, format, Some(attrs.as_opaque()), NonNull::from(&mut raw)) };
    assert_eq!(status, kCVReturnSuccess);
    // SAFETY: Creation transferred the result's owned reference.
    let buffer = unsafe { CFRetained::from_raw(NonNull::new(raw).expect("planar fixture")) };
    let flags = CVPixelBufferLockFlags::empty();
    // SAFETY: The fixture is the only writer and the lock is paired below.
    assert_eq!(unsafe { CVPixelBufferLockBaseAddress(&buffer, flags) }, kCVReturnSuccess);
    for (index, values) in [&[luma][..], &[cb, cr][..]].into_iter().enumerate() {
        let stride = CVPixelBufferGetBytesPerRowOfPlane(&buffer, index);
        let height = CVPixelBufferGetHeightOfPlane(&buffer, index);
        let raw = CVPixelBufferGetBaseAddressOfPlane(&buffer, index).cast::<u8>();
        assert!(!raw.is_null());
        // SAFETY: This plane is locked for unique writes and contains stride bytes per row.
        let plane = unsafe { std::slice::from_raw_parts_mut(raw, stride * height) };
        if ten_bit {
            for (pixel, &value) in plane.as_chunks_mut::<2>().0.iter_mut().zip(values.iter().cycle()) {
                pixel.copy_from_slice(&(u16::from(value) << 8).to_le_bytes());
            }
        } else {
            for (pixel, &value) in plane.iter_mut().zip(values.iter().cycle()) {
                *pixel = value;
            }
        }
    }
    // SAFETY: The populated producer storage is complete before publication.
    assert_eq!(unsafe { CVPixelBufferUnlockBaseAddress(&buffer, flags) }, kCVReturnSuccess);
    unsafe fn release(raw: NonNull<c_void>) {
        // SAFETY: This callback owns the Core Video reference published by the fixture.
        drop(unsafe { CFRetained::<CVPixelBuffer>::from_raw(raw.cast()) });
    }
    // SAFETY: The retained fixture remains immutable until the renderer's frame lease retires.
    let frame = unsafe { CoreVideoFrame::from_retained(CFRetained::into_raw(buffer).cast(), release) };
    ExternalTextureHandle::new(ExternalTextureKind::CoreVideo, (4, 4), frame)
}
