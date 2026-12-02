//! Offscreen Metal rendering and owned pixel readback.

use crate::{FrameParameters, FrameStats, GpuContext, MetalError, WindowGpuState, target};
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
    let command = context.queue().commandBuffer().ok_or("Could not acquire an offscreen command buffer")?;
    let mut window = WindowGpuState::new(context)?;
    window.update_scene(scene)?;
    let frame = window.encode(&command, &texture, FrameParameters { scale_factor: scale, frame_time_s, ..FrameParameters::default() })?;
    let blit = command.blitCommandEncoder().ok_or("Could not start Metal readback")?;
    unsafe {
        blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
            &texture, 0, 0, MTLOrigin { x: 0, y: 0, z: 0 },
            MTLSize { width: width_px, height: height_px, depth: 1 }, &pixels, 0, stride, length,
        );
    }
    blit.endEncoding();
    command.commit();
    command.waitUntilCompleted();
    if command.status() != MTLCommandBufferStatus::Completed {
        let error = command.error().map_or_else(|| format!("{:?}", command.status()), |error| error.to_string());
        return Err(format!("Metal capture failed: {error}").into());
    }
    let gpu_time = Duration::from_secs_f64((command.GPUEndTime() - command.GPUStartTime()).max(0.0));
    let mut rgba = Vec::with_capacity(row * height_px);
    // The readback buffer has retired, with each row aligned to the required pitch.
    let bytes = unsafe { std::slice::from_raw_parts(pixels.contents().cast::<u8>().as_ptr(), length) };
    for scanline in bytes.chunks_exact(stride) {
        rgba.extend_from_slice(&scanline[..row]);
    }
    let (_, _, feedback) = window.completed_spatial().ok_or("Metal capture has no completed feedback")?;
    Ok(Readback { width, height, rgba, frame, gpu_time, feedback })
}
