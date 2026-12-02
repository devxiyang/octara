//! Offscreen readback of a scene published by the native pipeline.

use octara::Picture;
use octara_pipeline::NativePublication;
use octara_render::pixels::dimensions;
use std::{error::Error, time::Duration};

pub fn window(publication: &NativePublication, scale: f32, time: Duration) -> Result<Picture, Box<dyn Error>> {
    publication
        .with_gpu_scene(|projection, _| {
            let size = projection.viewport.size;
            let (width, height) = dimensions((size.width, size.height), scale)?;
            Ok(octara_gpu::capture(&projection.scene, width, height, scale, time.as_secs_f64())?)
        })
        .ok_or_else(|| "the window has no published GPU scene".to_owned())?
}
