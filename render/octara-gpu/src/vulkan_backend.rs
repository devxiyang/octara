//! Vulkan capability discovery before native window setup.

use crate::{
    DeviceDrawnFrame, DeviceGeneration, DrawableAcquisition, DrawablePresent, DrawableTarget, FrameParameters, GpuBackend, GpuDevice,
    GpuError, SurfaceSession,
};
use octara_model::{
    paint::Picture,
    telemetry::{FrameBackend, FrameCapabilities},
};
use octara_render::{GpuScene, OutputColor};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use std::sync::Arc;

#[derive(Default)]
pub struct VulkanBackend;

#[derive(Clone)]
pub struct VulkanSurfaceSession {
    _private: (),
}

pub struct VulkanGpuDevice {
    generation: Arc<DeviceGeneration>,
}

pub struct VulkanDrawableTarget {
    _private: (),
}

impl GpuBackend for VulkanBackend {
    type Device = VulkanGpuDevice;
    type Surface = VulkanSurfaceSession;

    unsafe fn create_surface(&self, _: RawDisplayHandle, _: RawWindowHandle) -> Result<Self::Surface, String> {
        Err(unavailable())
    }

    fn create_device(&self, _: &Self::Surface, _: Arc<DeviceGeneration>) -> Result<Self::Device, String> {
        Err(RENDERER_UNAVAILABLE.into())
    }
}

impl SurfaceSession for VulkanSurfaceSession {
    type Device = VulkanGpuDevice;

    fn configure(&self, _: &Self::Device, _: [u32; 2], _: bool) -> Result<OutputColor, String> {
        Err(RENDERER_UNAVAILABLE.into())
    }

    fn acquire(&self, _: OutputColor) -> DrawableAcquisition<VulkanDrawableTarget> {
        DrawableAcquisition::Lost
    }
}

impl GpuDevice for VulkanGpuDevice {
    type Drawable = VulkanDrawableTarget;

    fn generation(&self) -> &Arc<DeviceGeneration> {
        &self.generation
    }

    fn frame_capabilities(&self) -> FrameCapabilities {
        FrameCapabilities::for_backend(FrameBackend::NativeVulkan)
    }

    fn draw(&self, _: Box<VulkanDrawableTarget>, _: &GpuScene, _: FrameParameters) -> Result<DeviceDrawnFrame<Self>, GpuError> {
        Err(GpuError::Unavailable)
    }

    fn capture(&self, _: &GpuScene, _: u32, _: u32, _: f32) -> Result<Picture, GpuError> {
        Err(GpuError::Unavailable)
    }

    fn shutdown(self) {}
}

impl DrawableTarget for VulkanDrawableTarget {
    fn present(self: Box<Self>) -> Result<DrawablePresent, String> {
        Err(RENDERER_UNAVAILABLE.into())
    }
}

pub fn capture(_: &GpuScene, _: u32, _: u32, _: f32) -> Result<Picture, GpuError> {
    Err(GpuError::Readback(unavailable()))
}

const RENDERER_UNAVAILABLE: &str = "the Vulkan 1.3 renderer is unavailable";

fn unavailable() -> String {
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "android"))]
    {
        use octara_render_vulkan::Probe;
        if let Err(error) = Probe::new().and_then(|probe| probe.select_adapter()) {
            return format!("{}: {}", error.code, error.message);
        }
        RENDERER_UNAVAILABLE.into()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "android")))]
    {
        "UNSUPPORTED_GPU_HARDWARE: this platform has no native renderer".into()
    }
}
