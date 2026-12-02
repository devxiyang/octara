//! Native Vulkan swapchain lifetime and timeline completion.

use crate::{
    DeviceDrawnFrame, DeviceGeneration, DrawableAcquisition, DrawablePresent, DrawableTarget, DrawnFrame, FrameParameters, FrameProfile,
    FrameProgress, GpuBackend, GpuDevice, GpuError, SurfaceSession, frame::ProgressPool, generation::Submission as SubmissionLease,
};
use octara_model::{
    capture::Picture,
    telemetry::{FrameBackend, FrameCapabilities},
};
use octara_render::{
    GpuScene, OutputColor,
    abi::{GpuFrameFeedback, WorldSpatial},
    curves::{GlyphBatch, GlyphBatchRequest},
};
use octara_render_vulkan::{
    AcquiredImage, FrameParameters as VulkanFrameParameters, GpuContext, Submission, Surface, VulkanError, WindowGpuState,
};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Default)]
pub struct VulkanBackend;

#[derive(Clone)]
pub struct VulkanSurfaceSession {
    surface: Surface,
    window: Rc<RefCell<Option<Window>>>,
    generation: Rc<RefCell<Option<Arc<DeviceGeneration>>>>,
}

pub struct VulkanGpuDevice {
    generation: Arc<DeviceGeneration>,
    context: Arc<GpuContext>,
}

impl VulkanGpuDevice {
    pub fn context(&self) -> &Arc<GpuContext> {
        &self.context
    }
}

pub struct VulkanDrawableTarget {
    image: AcquiredImage,
    color: OutputColor,
    window: Rc<RefCell<Option<Window>>>,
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
    fn for_device<'a>(slot: &'a mut Option<Self>, device: &VulkanGpuDevice) -> Result<&'a mut Self, GpuError> {
        if slot.as_ref().is_none_or(|window| window.device_generation != device.generation.number()) {
            let state = WindowGpuState::new(device.context.clone()).map_err(encode_error)?;
            *slot = Some(Self {
                device_generation: device.generation.number(),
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

impl GpuBackend for VulkanBackend {
    type Device = VulkanGpuDevice;
    type Surface = VulkanSurfaceSession;

    unsafe fn create_surface(&self, display: RawDisplayHandle, window: RawWindowHandle) -> Result<Self::Surface, String> {
        // SAFETY: The window owner promises the display and window handles outlive the surface.
        let surface = unsafe { Surface::new(display, window) }.map_err(|error| error.to_string())?;
        Ok(VulkanSurfaceSession { surface, window: Rc::default(), generation: Rc::default() })
    }

    fn create_device(&self, surface: &Self::Surface, generation: Arc<DeviceGeneration>) -> Result<Self::Device, String> {
        let context = GpuContext::for_surface(&surface.surface).map_err(|error| error.to_string())?;
        Ok(VulkanGpuDevice { generation, context })
    }
}

impl SurfaceSession for VulkanSurfaceSession {
    type Device = VulkanGpuDevice;

    fn missing_glyphs(&self, device: &Self::Device, scene: &GpuScene) -> Result<Option<GlyphBatchRequest>, GpuError> {
        let mut slot = self.window.borrow_mut();
        Ok(Window::for_device(&mut slot, device)?.state.missing_glyphs(scene))
    }

    fn configure(&self, device: &Self::Device, size: [u32; 2], transparent: bool) -> Result<Option<OutputColor>, String> {
        match self.surface.configure(&device.context, size, transparent) {
            Ok(color) => {
                self.generation.replace(Some(device.generation.clone()));
                Ok(Some(color))
            }
            Err(VulkanError::OutOfDate) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    fn set_surface_memory_pressure(&self, pressure: octara_model::memory::MemoryPressure) {
        if let Ok(mut slot) = self.window.try_borrow_mut()
            && let Some(window) = slot.as_mut()
        {
            window.trim_pending = pressure != octara_model::memory::MemoryPressure::Normal;
            window.poll();
        }
    }

    fn spatial_reader(&self) -> crate::SpatialReader {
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

    fn with_completed_spatial<R>(&self, read: impl FnOnce(u64, &[WorldSpatial], GpuFrameFeedback) -> R) -> Option<R> {
        let window = self.window.try_borrow().ok()?;
        let (frame_index, world, feedback) = window.as_ref()?.state.completed_spatial()?;
        Some(read(frame_index, world, feedback))
    }

    fn poll_completion(&self) {
        if let Ok(mut slot) = self.window.try_borrow_mut()
            && let Some(window) = slot.as_mut()
        {
            window.poll();
        }
    }

    fn acquire(&self, color: OutputColor) -> DrawableAcquisition<VulkanDrawableTarget> {
        self.poll_completion();
        if self.window.borrow().as_ref().is_some_and(|window| window.flight.is_some()) {
            return DrawableAcquisition::Retry;
        }
        match self.surface.acquire() {
            Ok(Some(image)) => DrawableAcquisition::Ready(VulkanDrawableTarget { image, color, window: self.window.clone() }),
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

impl GpuDevice for VulkanGpuDevice {
    type Drawable = VulkanDrawableTarget;

    fn generation(&self) -> &Arc<DeviceGeneration> {
        &self.generation
    }

    fn install_glyph_batch(&self, batch: GlyphBatch) -> Result<(), GpuError> {
        self.context.install_glyph_batch(batch).map_err(encode_error)
    }

    fn set_memory_pressure(&self, pressure: octara_model::memory::MemoryPressure) {
        self.context.set_glyph_memory_pressure(pressure);
        if pressure != octara_model::memory::MemoryPressure::Normal {
            self.context.trim_unused_images();
        }
    }

    fn frame_capabilities(&self) -> FrameCapabilities {
        let mut caps = FrameCapabilities::for_backend(FrameBackend::NativeVulkan);
        caps.present = cfg!(target_os = "linux");
        caps
    }

    fn draw(
        &self,
        mut target: VulkanDrawableTarget,
        scene: &GpuScene,
        parameters: FrameParameters,
    ) -> Result<DeviceDrawnFrame<Self>, GpuError> {
        if self.generation.is_lost() {
            return Err(GpuError::Unavailable);
        }
        let (profile, progress) = {
            let mut slot = target.window.borrow_mut();
            let window = Window::for_device(&mut slot, self)?;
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
                Some(Flight { completion: frame.completion, progress: progress.clone(), _submission: self.generation.begin_submission() });
            (FrameProfile { frame_index: frame.frame_index, encode: frame.encode, scene_updated, draw_calls: frame.draw_calls }, progress)
        };
        Ok(DrawnFrame { target, stamp: parameters.stamp, profile, progress })
    }

    fn capture(&self, scene: &GpuScene, width: u32, height: u32, scale: f32, time_s: f64) -> Result<Picture, GpuError> {
        readback(self.context.clone(), scene, width, height, scale, time_s)
    }

    fn shutdown(self) {
        let _ = self.context.wait_idle();
    }
}

impl DrawableTarget for VulkanDrawableTarget {
    fn present(self) -> Result<DrawablePresent, String> {
        match self.image.present() {
            Ok(()) => Ok(DrawablePresent::Presented),
            Err(VulkanError::OutOfDate) => Ok(DrawablePresent::Reconfigure),
            Err(error) => Err(error.to_string()),
        }
    }

    fn suboptimal(&self) -> bool {
        self.image.suboptimal()
    }
}

pub fn capture(scene: &GpuScene, width: u32, height: u32, scale: f32, time_s: f64) -> Result<Picture, GpuError> {
    let context = GpuContext::headless().map_err(readback_error)?;
    readback(context, scene, width, height, scale, time_s)
}

fn readback(context: Arc<GpuContext>, scene: &GpuScene, width: u32, height: u32, scale: f32, time_s: f64) -> Result<Picture, GpuError> {
    let pixels = octara_render_vulkan::capture_frame(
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
