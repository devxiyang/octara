//! Synchronous command encoding and shared-device ownership.

use super::MetalDrawableTarget;
use crate::{DeviceDrawnFrame, DeviceGeneration, DrawnFrame, FrameParameters, FrameProfile, GpuDevice, GpuError};
use objc2_metal::{MTLCommandBuffer, MTLCommandQueue};
use objc2_quartz_core::CAMetalDrawable;
use octara_model::{
    capture::Picture,
    telemetry::{FrameBackend, FrameCapabilities},
};
use octara_render::{GpuScene, OutputColor};
use octara_render_metal::{GpuContext, WindowGpuState};
use std::sync::Arc;

pub struct MetalGpuDevice {
    context: Arc<GpuContext>,
    generation: Arc<DeviceGeneration>,
}

pub(super) struct Window {
    generation: u64,
    pub(super) state: WindowGpuState,
    scene_revision: Option<u64>,
    progress: crate::frame::ProgressPool,
}

impl MetalGpuDevice {
    pub(super) fn new(generation: Arc<DeviceGeneration>) -> Result<Self, String> {
        let context = GpuContext::system_default().map_err(|error| error.to_string())?;
        Ok(Self { context, generation })
    }

    pub fn context(&self) -> &Arc<GpuContext> {
        &self.context
    }
}

impl GpuDevice for MetalGpuDevice {
    type Drawable = MetalDrawableTarget;

    fn generation(&self) -> &Arc<DeviceGeneration> {
        &self.generation
    }

    fn set_memory_pressure(&self, pressure: octara_model::memory::MemoryPressure) {
        self.context.set_glyph_memory_pressure(pressure);
        if pressure != octara_model::memory::MemoryPressure::Normal {
            self.context.trim_unused_images();
        }
    }

    fn frame_capabilities(&self) -> FrameCapabilities {
        FrameCapabilities::for_backend(FrameBackend::NativeMetal)
    }

    fn draw(
        &self,
        mut target: MetalDrawableTarget,
        scene: &GpuScene,
        parameters: FrameParameters,
    ) -> Result<DeviceDrawnFrame<Self>, GpuError> {
        if self.generation.is_lost() {
            return Err(GpuError::Unavailable);
        }
        let command =
            self.context.queue().commandBuffer().ok_or_else(|| GpuError::Encode("Metal could not create a command buffer".into()))?;
        let stamp = parameters.stamp;
        let (profile, progress) = {
            let mut slot = target.window.borrow_mut();
            if slot.as_ref().is_none_or(|window| window.generation != self.generation.number()) {
                let mut state = WindowGpuState::new(self.context.clone()).map_err(|error| GpuError::Encode(error.to_string()))?;
                let (active, pressure) = target.policy.get();
                state.set_glyph_window_active(active);
                state.set_effect_visible(active);
                state.set_effect_memory_pressure(pressure);
                *slot = Some(Window {
                    generation: self.generation.number(),
                    state,
                    scene_revision: None,
                    progress: crate::frame::ProgressPool::default(),
                });
            }
            let window = slot.as_mut().expect("Metal window state was installed");
            if !window.state.ready_for_frame() {
                return Err(GpuError::Busy);
            }
            let scene_updated = window.scene_revision != Some(parameters.scene_revision);
            if scene_updated {
                window.state.update_scene(scene).map_err(|error| GpuError::Encode(error.to_string()))?;
                window.scene_revision = Some(parameters.scene_revision);
            }
            let color = if target.color == OutputColor::SrgbOpaque { [0.0, 0.0, 0.0, 1.0] } else { [0.0; 4] };
            let stats = window
                .state
                .encode(
                    &command,
                    &target.drawable.texture(),
                    octara_render_metal::FrameParameters {
                        scale_factor: parameters.scale,
                        frame_time_s: stamp.sample.sampled_at.as_secs_f64(),
                        pointer_px: parameters.pointer_px,
                        clear_color: color,
                    },
                )
                .map_err(|error| GpuError::Encode(error.to_string()))?;
            (
                FrameProfile { frame_index: stats.frame_index, encode: stats.encode, scene_updated, draw_calls: stats.render_executions },
                window.progress.acquire(stamp),
            )
        };
        target.encode(command, progress.clone(), self.generation.clone());
        Ok(DrawnFrame { target, stamp, profile, progress })
    }

    fn capture(&self, scene: &GpuScene, width: u32, height: u32, scale: f32, time_s: f64) -> Result<Picture, GpuError> {
        readback(self.context.clone(), scene, width, height, scale, time_s)
    }

    fn shutdown(self) {
        if self.generation.pending_submissions() != 0
            && let Some(barrier) = self.context.queue().commandBuffer()
        {
            barrier.commit();
            barrier.waitUntilCompleted();
        }
    }
}

pub fn capture(scene: &GpuScene, width: u32, height: u32, scale: f32, time_s: f64) -> Result<Picture, GpuError> {
    let context = GpuContext::system_default().map_err(|error| GpuError::Readback(error.to_string()))?;
    readback(context, scene, width, height, scale, time_s)
}

fn readback(context: Arc<GpuContext>, scene: &GpuScene, width: u32, height: u32, scale: f32, time_s: f64) -> Result<Picture, GpuError> {
    let pixels = octara_render_metal::capture(context, scene, width, height, scale, time_s)
        .map_err(|error| GpuError::Readback(error.to_string()))?;
    Picture::new(pixels.width, pixels.height, pixels.rgba).ok_or_else(|| GpuError::Readback("Metal returned an invalid RGBA buffer".into()))
}
