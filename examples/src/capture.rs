//! Offscreen capture using the same GPU scene projection as the native host.

use octara::{Picture, WindowRuntime};
use octara_pipeline::GpuProjection;
use octara_render::pixels::dimensions;

pub fn window(window: &WindowRuntime, scale: f32) -> Result<Picture, Box<dyn std::error::Error>> {
    let frame = window.last_commit().and_then(|frame| frame.draw.as_deref()).ok_or("missing published drawing")?;
    let projected = GpuProjection::from_draw(frame)?;
    let (width, height) = dimensions((frame.size.width, frame.size.height), scale)?;
    Ok(octara_gpu::capture(&projected.scene, width, height, scale)?)
}
