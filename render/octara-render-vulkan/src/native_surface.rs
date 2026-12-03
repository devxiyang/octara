//! Native Vulkan swapchain lifetime and timeline completion.

use crate::{AcquiredImage, FrameParameters as VulkanFrameParameters, GpuContext, Submission, Surface, VulkanError, WindowGpuState};
use octara_core::model::{capture::Picture, memory::MemoryPressure};
use octara_render::{
    GpuScene, OutputColor,
    abi::{GpuFrameFeedback, WorldSpatial},
    curves::GlyphBatchRequest,
};
use octara_render::{
    device::{DeviceGeneration, Submission as SubmissionLease},
    presentation::{
        DrawableAcquisition, DrawablePresent, DrawnFrame, FrameParameters, FrameProfile, FrameProgress, GpuError, ProgressPool,
        SpatialReader,
    },
};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone)]
pub struct VulkanSurface {
    surface: Surface,
    window: Rc<RefCell<Option<Window>>>,
    generation: Rc<RefCell<Option<Arc<DeviceGeneration>>>>,
}

pub struct VulkanDrawableTarget {
    image: AcquiredImage,
    color: OutputColor,
}

struct Window {
    device_generation: u64,
    state: WindowGpuState,
    scene_revision: Option<u64>,
    progress: ProgressPool,
    flight: Option<Flight>,
    trim_pending: bool,
}

struct Flight {
    completion: Submission,
    progress: FrameProgress,
    _submission: SubmissionLease,
}

impl Window {
    fn for_generation<'a>(
        slot: &'a mut Option<Self>,
        context: &Arc<GpuContext>,
        generation: &DeviceGeneration,
    ) -> Result<&'a mut Self, GpuError> {
        if slot.as_ref().is_none_or(|window| window.device_generation != generation.number()) {
            let state = WindowGpuState::new(context.clone()).map_err(encode_error)?;
            *slot = Some(Self {
                device_generation: generation.number(),
                state,
                scene_revision: None,
                progress: ProgressPool::default(),
                flight: None,
                trim_pending: false,
            });
        }
        Ok(slot.as_mut().expect("Vulkan window state was installed"))
    }

    fn poll(&mut self) {
        if self.flight.as_ref().is_some_and(|flight| flight.completion.is_complete()) {
            let flight = self.flight.take().expect("completed Vulkan submission");
            flight.progress.complete(None);
        }
        if self.flight.is_none() && self.trim_pending {
            self.state.release_glyph_cache();
            self.trim_pending = false;
        }
    }
}

impl VulkanSurface {
    /// Bind a window to the physical Vulkan swapchain.
    ///
    /// # Safety
    /// Both raw handles must remain live until the surface is destroyed.
    pub unsafe fn from_window(display: RawDisplayHandle, window: RawWindowHandle) -> Result<Self, String> {
        // SAFETY: The caller keeps both handles valid for this surface's lifetime.
        let surface = unsafe { Surface::new(display, window) }.map_err(|error| error.to_string())?;
        Ok(Self { surface, window: Rc::default(), generation: Rc::default() })
    }

    pub fn physical_surface(&self) -> &Surface {
        &self.surface
    }

    pub fn missing_glyphs(
        &self,
        context: &Arc<GpuContext>,
        generation: &DeviceGeneration,
        scene: &GpuScene,
    ) -> Result<Option<GlyphBatchRequest>, GpuError> {
        let mut slot = self.window.borrow_mut();
        Ok(Window::for_generation(&mut slot, context, generation)?.state.missing_glyphs(scene))
    }

    pub fn configure(
        &self,
        context: &Arc<GpuContext>,
        generation: &Arc<DeviceGeneration>,
        size: [u32; 2],
        transparent: bool,
    ) -> Result<Option<OutputColor>, String> {
        match self.surface.configure(context, size, transparent) {
            Ok(color) => {
                self.generation.replace(Some(generation.clone()));
                Ok(Some(color))
            }
            Err(VulkanError::OutOfDate) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    pub fn set_surface_memory_pressure(&self, pressure: octara_core::model::memory::MemoryPressure) {
        if let Ok(mut slot) = self.window.try_borrow_mut()
            && let Some(window) = slot.as_mut()
        {
            window.trim_pending = pressure != octara_core::model::memory::MemoryPressure::Normal;
            window.poll();
        }
    }

    pub fn spatial_reader(&self) -> SpatialReader {
        let window = Rc::downgrade(&self.window);
        Box::new(move |visit| {
            if let Some(window) = window.upgrade()
                && let Ok(window) = window.try_borrow()
                && let Some((index, world, _)) = window.as_ref().and_then(|window| window.state.completed_spatial())
            {
                visit(index, world);
            }
        })
    }

    pub fn with_completed_spatial<R>(&self, read: impl FnOnce(u64, &[WorldSpatial], GpuFrameFeedback) -> R) -> Option<R> {
        let window = self.window.try_borrow().ok()?;
        let (frame_index, world, feedback) = window.as_ref()?.state.completed_spatial()?;
        Some(read(frame_index, world, feedback))
    }

    pub fn poll_completion(&self) {
        if let Ok(mut slot) = self.window.try_borrow_mut()
            && let Some(window) = slot.as_mut()
        {
            window.poll();
        }
    }

    pub fn acquire(&self, color: OutputColor) -> DrawableAcquisition<VulkanDrawableTarget> {
        self.poll_completion();
        if self.window.borrow().as_ref().is_some_and(|window| window.flight.is_some()) {
            return DrawableAcquisition::Retry;
        }
        match self.surface.acquire() {
            Ok(Some(image)) => DrawableAcquisition::Ready(VulkanDrawableTarget { image, color }),
            Ok(None) => DrawableAcquisition::Retry,
            Err(VulkanError::OutOfDate) => DrawableAcquisition::Reconfigure,
            Err(error) => {
                if error.device_lost()
                    && let Some(generation) = self.generation.borrow().as_ref()
                {
                    generation.mark_lost();
                }
                DrawableAcquisition::Lost
            }
        }
    }
}

impl VulkanSurface {
    pub fn ready_for_scene_write(&self) -> bool {
        self.poll_completion();
        self.window.try_borrow().ok().is_some_and(|window| window.as_ref().is_none_or(|window| window.flight.is_none()))
    }

    pub fn draw(
        &self,
        context: &Arc<GpuContext>,
        generation: &Arc<DeviceGeneration>,
        mut target: VulkanDrawableTarget,
        scene: &GpuScene,
        parameters: FrameParameters,
    ) -> Result<DrawnFrame<VulkanDrawableTarget>, GpuError> {
        if generation.is_lost() {
            return Err(GpuError::Unavailable);
        }
        if !target.image.belongs_to(&self.surface) {
            return Err(GpuError::Encode("the drawable is no longer current on this Vulkan surface".into()));
        }
        let (profile, progress) = {
            let mut slot = self.window.borrow_mut();
            let window = Window::for_generation(&mut slot, context, generation)?;
            window.poll();
            if !window.state.ready_for_frame() {
                return Err(GpuError::Busy);
            }
            let scene_updated = window.scene_revision != Some(parameters.scene_revision);
            if scene_updated {
                window.state.update_scene(scene).map_err(encode_error)?;
                window.scene_revision = Some(parameters.scene_revision);
            }
            let clear_color = if target.color == OutputColor::SrgbOpaque { [0.0, 0.0, 0.0, 1.0] } else { [0.0; 4] };
            let frame = window
                .state
                .submit(
                    &mut target.image,
                    VulkanFrameParameters {
                        scale_factor: parameters.scale,
                        frame_time_s: parameters.stamp.sample.sampled_at.as_secs_f64(),
                        pointer_px: parameters.pointer_px,
                        clear_color,
                    },
                )
                .map_err(encode_error)?;
            let progress = window.progress.acquire(parameters.stamp);
            window.flight =
                Some(Flight { completion: frame.completion, progress: progress.clone(), _submission: generation.begin_submission() });
            (FrameProfile { frame_index: frame.frame_index, encode: frame.encode, scene_updated, draw_calls: frame.draw_calls }, progress)
        };
        Ok(DrawnFrame { target, stamp: parameters.stamp, profile, progress })
    }
}

impl GpuContext {
    pub fn set_memory_pressure(&self, pressure: MemoryPressure) {
        self.set_glyph_memory_pressure(pressure);
        if pressure != MemoryPressure::Normal {
            self.trim_unused_images();
        }
    }

    pub fn drain(&self, _: &DeviceGeneration) {
        let _ = self.wait_idle();
    }

    pub fn capture_picture(
        self: &Arc<Self>,
        scene: &GpuScene,
        width: u32,
        height: u32,
        scale: f32,
        time_s: f64,
    ) -> Result<Picture, GpuError> {
        readback(self.clone(), scene, width, height, scale, time_s)
    }
}

impl VulkanDrawableTarget {
    pub fn present(self) -> Result<DrawablePresent, String> {
        match self.image.present() {
            Ok(false) => Ok(DrawablePresent::Presented),
            Ok(true) => Ok(DrawablePresent::PresentedSuboptimal),
            Err(VulkanError::OutOfDate) => Ok(DrawablePresent::Reconfigure),
            Err(error) => Err(error.to_string()),
        }
    }

    pub fn suboptimal(&self) -> bool {
        self.image.suboptimal()
    }
}

pub fn capture_picture(scene: &GpuScene, width: u32, height: u32, scale: f32, time_s: f64) -> Result<Picture, GpuError> {
    let context = GpuContext::headless().map_err(readback_error)?;
    readback(context, scene, width, height, scale, time_s)
}

fn readback(context: Arc<GpuContext>, scene: &GpuScene, width: u32, height: u32, scale: f32, time_s: f64) -> Result<Picture, GpuError> {
    let pixels = crate::capture_frame(
        context,
        scene,
        width,
        height,
        VulkanFrameParameters { scale_factor: scale, frame_time_s: time_s, ..Default::default() },
    )
    .map_err(readback_error)?;
    Picture::new(pixels.width, pixels.height, pixels.rgba)
        .ok_or_else(|| GpuError::Readback("Vulkan returned an invalid RGBA buffer".into()))
}

fn encode_error(error: VulkanError) -> GpuError {
    match error {
        VulkanError::Busy => GpuError::Busy,
        error => GpuError::Encode(error.to_string()),
    }
}

fn readback_error(error: VulkanError) -> GpuError {
    GpuError::Readback(error.to_string())
}
