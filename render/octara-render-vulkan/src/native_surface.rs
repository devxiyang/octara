//! Native Vulkan swapchain lifetime and timeline completion.

use crate::frame::{FrameRenderer, FrameSource, MappedFramePool, MappedVulkanFrame, MappedVulkanFrameWriter, RenderTarget};
use crate::{AcquiredImage, GpuContext, Submission, Surface, VulkanError};
use octara_core::model::{memory::MemoryPressure, window::WindowColorSpace};
use octara_render::{
    OutputColor,
    frame::{
        assets::{DeviceAssets, FrameAssets, FrameReservation, GpuCompletionToken},
        view::FrameView,
    },
};
use octara_render::{
    device::{DeviceGeneration, Submission as SubmissionLease},
    presentation::{
        DrawableAcquisition, DrawablePresent, DrawnFrame, FrameParameters, FrameProfile, FrameProgress, GpuError, ProgressPool,
    },
};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone)]
pub struct VulkanSurface {
    surface: Surface,
    color_space: WindowColorSpace,
    frame_window: Rc<RefCell<Option<FrameWindow>>>,
    mapped: MappedFramePool,
    generation: Rc<RefCell<Option<Arc<DeviceGeneration>>>>,
}

pub struct VulkanDrawableTarget {
    image: AcquiredImage,
    color: OutputColor,
    generation: Option<Arc<DeviceGeneration>>,
    reservation: Option<(FrameReservation, DeviceAssets)>,
}

struct FrameWindow {
    device_generation: u64,
    state: FrameRenderer,
    progress: ProgressPool,
    flight: Option<Flight>,
}

impl Drop for FrameWindow {
    fn drop(&mut self) {
        if let Some(flight) = self.flight.take() {
            let completed = flight.completion.wait().is_ok();
            flight.finish(completed);
        }
    }
}

struct Flight {
    completion: Submission,
    progress: FrameProgress,
    _submission: SubmissionLease,
    assets: Option<(DeviceAssets, GpuCompletionToken)>,
}

impl Flight {
    fn finish(self, success: bool) {
        if let Some((assets, token)) = self.assets {
            assets.complete(token, success);
        }
        if success {
            self.progress.complete(None);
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
        Ok(Self {
            surface,
            color_space: WindowColorSpace::default(),
            frame_window: Rc::default(),
            mapped: MappedFramePool::default(),
            generation: Rc::default(),
        })
    }

    pub fn with_color_space(mut self, color_space: WindowColorSpace) -> Self {
        self.color_space = color_space;
        self
    }

    pub fn physical_surface(&self) -> &Surface {
        &self.surface
    }

    pub fn configure(
        &self,
        context: &Arc<GpuContext>,
        generation: &Arc<DeviceGeneration>,
        size: [u32; 2],
        transparent: bool,
    ) -> Result<Option<OutputColor>, String> {
        match self.surface.configure(context, size, transparent, self.color_space) {
            Ok(color) => {
                self.generation.replace(Some(generation.clone()));
                Ok(Some(color))
            }
            Err(VulkanError::OutOfDate) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    pub fn set_surface_memory_pressure(&self, pressure: octara_core::model::memory::MemoryPressure) {
        if pressure == MemoryPressure::Critical {
            self.mapped.trim();
        }
        if let Ok(mut slot) = self.frame_window.try_borrow_mut()
            && let Some(window) = slot.as_mut()
        {
            window.state.set_memory_pressure(pressure);
        }
    }

    pub fn poll_completion(&self) {
        if let Ok(mut slot) = self.frame_window.try_borrow_mut()
            && let Some(window) = slot.as_mut()
            && let Some(flight) = &window.flight
        {
            match flight.completion.completion_status() {
                Ok(true) => {
                    window.flight.take().expect("completed Vulkan frame").finish(true);
                    let _ = window.state.retire_completed();
                }
                Err(error) if error.device_lost() => {
                    if let Some(generation) =
                        self.generation.borrow().as_ref().filter(|current| current.number() == window.device_generation)
                    {
                        generation.mark_lost();
                    }
                    window.flight.take().expect("failed Vulkan frame").finish(false);
                }
                _ => {}
            }
        }
    }

    pub fn acquire(&self, color: OutputColor) -> DrawableAcquisition<VulkanDrawableTarget> {
        self.poll_completion();
        if self.frame_window.borrow().as_ref().is_some_and(|window| window.flight.is_some()) {
            return DrawableAcquisition::Retry;
        }
        match self.surface.acquire() {
            Ok(Some(image)) => DrawableAcquisition::Ready(VulkanDrawableTarget {
                image,
                color,
                generation: self.generation.borrow().clone(),
                reservation: None,
            }),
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
    /// Records and queues a sealed frame for the acquired native drawable.
    pub fn draw_frame(
        &self,
        context: &Arc<GpuContext>,
        generation: &Arc<DeviceGeneration>,
        target: VulkanDrawableTarget,
        view: FrameView<'_>,
        assets: &FrameAssets,
        parameters: FrameParameters,
    ) -> Result<DrawnFrame<VulkanDrawableTarget>, GpuError> {
        self.draw_source(context, generation, target, FrameSource::Staged(view), assets, parameters)
    }

    /// Leases a second slot so CPU paint can run while a submitted frame retires.
    pub fn mapped_writer(
        &self,
        context: &Arc<GpuContext>,
        generation: &DeviceGeneration,
        viewport_px: [f32; 2],
        scale: f32,
    ) -> Result<MappedVulkanFrameWriter, GpuError> {
        if generation.is_lost() || !context.supports_mapped_frames() {
            return Err(GpuError::Unavailable);
        }
        self.mapped.writer(context, generation.number(), viewport_px, scale).map_err(|error| match error {
            VulkanError::Unsupported(_)
            | VulkanError::Driver(ash::vk::Result::ERROR_OUT_OF_HOST_MEMORY | ash::vk::Result::ERROR_OUT_OF_DEVICE_MEMORY) => {
                GpuError::Unavailable
            }
            error if error.device_lost() => {
                context.mark_lost();
                generation.mark_lost();
                GpuError::Unavailable
            }
            error => encode_error(error),
        })
    }

    /// Submits a sealed mapped slot. Ownership remains with Vulkan through GPU completion.
    pub fn draw_mapped_frame(
        &self,
        context: &Arc<GpuContext>,
        generation: &Arc<DeviceGeneration>,
        target: VulkanDrawableTarget,
        frame: MappedVulkanFrame,
        assets: &FrameAssets,
        parameters: FrameParameters,
    ) -> Result<DrawnFrame<VulkanDrawableTarget>, GpuError> {
        if !frame.belongs_to(&context.device, Some(generation.number())) {
            return Err(GpuError::Unavailable);
        }
        self.draw_source(context, generation, target, FrameSource::Mapped(frame), assets, parameters)
    }

    fn draw_source(
        &self,
        context: &Arc<GpuContext>,
        generation: &Arc<DeviceGeneration>,
        mut target: VulkanDrawableTarget,
        source: FrameSource<'_>,
        assets: &FrameAssets,
        parameters: FrameParameters,
    ) -> Result<DrawnFrame<VulkanDrawableTarget>, GpuError> {
        if generation.is_lost() {
            return Err(GpuError::Unavailable);
        }
        if !target.image.belongs_to(&self.surface) || !Arc::ptr_eq(context, target.image.context()) {
            return Err(GpuError::Encode("the drawable is no longer current on this Vulkan device and surface".into()));
        }
        match &target.reservation {
            Some((reservation, owner))
                if reservation.device_generation() == generation.number()
                    && owner.owns(reservation)
                    && reservation.owns_assets(assets)
                    && context.current_frame_assets().is_some_and(|policy| policy.owns(reservation)) => {}
            None if assets.device_generation().is_none() => {}
            _ => return Err(GpuError::Encode("the frame reservation does not belong to this Vulkan device and asset table".into())),
        }
        self.poll_completion();
        let mut slot = self.frame_window.borrow_mut();
        if slot.as_ref().is_none_or(|window| window.device_generation != generation.number()) {
            *slot = Some(FrameWindow {
                device_generation: generation.number(),
                state: FrameRenderer::new(context.clone()).map_err(encode_error)?,
                progress: ProgressPool::default(),
                flight: None,
            });
        }
        let window = slot.as_mut().expect("the Vulkan frame window is installed");
        if window.flight.is_some() {
            return Err(GpuError::Busy);
        }
        let (image, view_image, extent, format) = target.image.target();
        let framebuffer = RenderTarget {
            image,
            view: view_image,
            extent,
            format,
            color: target.color,
            present: Some(target.image.sync().map_err(encode_error)?),
            copy: None,
        };
        let clear = if target.image.is_transparent() { [0.0; 4] } else { [0.0, 0.0, 0.0, 1.0] };
        let submitted = window.state.submit(&framebuffer, source, assets, clear).map_err(|error| {
            if error.device_lost() {
                generation.mark_lost();
                GpuError::Unavailable
            } else {
                encode_error(error)
            }
        })?;
        target.image.submitted(submitted.submission.clone());
        let progress = window.progress.acquire(parameters.stamp);
        window.flight = Some(Flight {
            completion: submitted.submission,
            progress: progress.clone(),
            _submission: generation.begin_submission(),
            assets: None,
        });
        if let Some((reservation, assets)) = target.reservation.take() {
            let flight = window.flight.as_mut().expect("the Vulkan frame is submitted");
            let token = GpuCompletionToken { device_gen: generation.number(), submission: flight.completion.epoch() };
            reservation.commit(token).map_err(|error| GpuError::Encode(error.to_string()))?;
            flight.assets = Some((assets, token));
        }
        let profile = FrameProfile {
            frame_index: submitted.index,
            encode: submitted.encode,
            draw_calls: submitted.draws,
            render_passes: submitted.render_passes,
            upload_bytes: submitted.upload_bytes,
        };
        Ok(DrawnFrame { target, stamp: parameters.stamp, profile, progress })
    }
}

impl GpuContext {
    pub fn set_memory_pressure(&self, pressure: MemoryPressure) {
        let policy = self.current_frame_assets();
        if let Some(assets) = &policy {
            assets.set_memory_pressure(pressure);
        }
        if pressure != MemoryPressure::Normal {
            self.physical_frames.lock().expect("Vulkan physical frame assets").trim(policy.as_ref());
        }
    }

    pub fn drain(&self, generation: &DeviceGeneration) {
        if generation.is_lost() {
            self.mark_lost();
        }
        let _ = self.wait_idle();
    }
}

impl VulkanDrawableTarget {
    /// Keeps rollback ownership until the frame reaches the Vulkan queue.
    pub fn set_frame_reservation(&mut self, reservation: FrameReservation, assets: DeviceAssets) {
        self.reservation = Some((reservation, assets));
    }

    pub fn present(self) -> Result<DrawablePresent, String> {
        match self.image.present() {
            Ok(false) => Ok(DrawablePresent::Presented),
            Ok(true) => Ok(DrawablePresent::PresentedSuboptimal),
            Err(VulkanError::OutOfDate) => Ok(DrawablePresent::Reconfigure),
            Err(error) => {
                if error.device_lost()
                    && let Some(generation) = &self.generation
                {
                    generation.mark_lost();
                }
                Err(error.to_string())
            }
        }
    }

    pub fn suboptimal(&self) -> bool {
        self.image.suboptimal()
    }
}

fn encode_error(error: VulkanError) -> GpuError {
    match error {
        VulkanError::Busy => GpuError::Busy,
        error => GpuError::Encode(error.to_string()),
    }
}
