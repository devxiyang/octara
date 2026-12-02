//! Offscreen readback of a scene owned by the native pipeline.

use octara::{Picture, WindowRuntime};
use octara_pipeline::NativeEngine;
use octara_render::pixels::dimensions;
use std::{error::Error, time::Duration};

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use octara_render_metal::capture_picture as scene;
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
pub use octara_render_vulkan::capture_picture as scene;

pub fn window(window: &WindowRuntime, scale: f32, time: Duration) -> Result<Picture, Box<dyn Error>> {
    let engine = window.host_engine::<NativeEngine>().ok_or("the window has no native engine")?;
    engine
        .with_gpu_scene(|projection, _| {
            let size = projection.viewport.size;
            let (width, height) = dimensions((size.width, size.height), scale)?;
            Ok(scene(&projection.scene, width, height, scale, time.as_secs_f64())?)
        })
        .ok_or_else(|| "the window has no committed GPU scene".to_owned())?
}
