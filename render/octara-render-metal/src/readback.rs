//! Offscreen Metal rendering and owned pixel readback.

use crate::{FrameParameters, FrameStats, GpuContext, MetalError, WindowGpuState, residency::Residency, submit::ReadbackCopy, target};
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use octara_render::{abi::GpuFrameFeedback, pages::GpuScene};
use std::{sync::Arc, time::Duration};

#[derive(Debug)]
pub struct Readback {
    pub width: u32,
    pub height: u32,
    /// Top-to-bottom premultiplied sRGB RGBA8 pixels.
    pub rgba: Vec<u8>,
    pub frame: FrameStats,
    pub gpu_time: Duration,
    pub feedback: GpuFrameFeedback,
}

/// Renders the native GPU scene into an offscreen texture using the display pass.
pub fn capture(
    context: Arc<GpuContext>,
    scene: &GpuScene,
    width: u32,
    height: u32,
    scale: f32,
    frame_time_s: f64,
) -> Result<Readback, MetalError> {
    let row = (width as usize).checked_mul(4).ok_or("Metal readback stride overflowed")?;
    let stride = row.checked_next_multiple_of(256).ok_or("Metal readback alignment overflowed")?;
    let height_px = height as usize;
    let width_px = width as usize;
    let length = stride.checked_mul(height_px).ok_or("Metal readback size overflowed")?;
    let texture = target::texture(
        context.device(),
        MTLPixelFormat::RGBA8Unorm_sRGB,
        width_px,
        height_px,
        MTLStorageMode::Private,
        MTLTextureUsage::RenderTarget,
    )?;
    let pixels = target::shared_buffer(context.device(), length)?;
    let mut residency = Residency::new(context.device(), "Octara offscreen readback")?;
    residency.add(ProtocolObject::from_ref(&*texture));
    residency.add(ProtocolObject::from_ref(&*pixels));
    residency.commit();
    let mut window = WindowGpuState::new(context)?;
    window.update_scene(scene)?;
    let frame = window.record(
        &texture,
        FrameParameters { scale_factor: scale, frame_time_s, ..FrameParameters::default() },
        Some(residency.set()),
        Some(ReadbackCopy { pixels: &pixels, size: MTLSize { width: width_px, height: height_px, depth: 1 }, row: stride, bytes: length }),
    )?;
    window.submit()?;
    let timing = window.wait_for_frame()?;
    let gpu_time = Duration::try_from_secs_f64(timing.gpu_end_s - timing.gpu_start_s).unwrap_or_default();
    let mut rgba = Vec::with_capacity(row * height_px);
    // The readback buffer has retired, with each row aligned to the required pitch.
    let bytes = unsafe { std::slice::from_raw_parts(pixels.contents().cast::<u8>().as_ptr(), length) };
    for scanline in bytes.chunks_exact(stride) {
        rgba.extend_from_slice(&scanline[..row]);
    }
    let (_, _, feedback) = window.completed_spatial().ok_or("Metal capture has no completed feedback")?;
    Ok(Readback { width, height, rgba, frame, gpu_time, feedback })
}
