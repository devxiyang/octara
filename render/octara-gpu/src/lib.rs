//! Native queue and drawable lifecycle for Octara.

#![cfg(not(target_arch = "wasm32"))]

mod backend;
mod frame;
mod generation;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod metal_backend;
mod readback;
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
mod vulkan_backend;

pub use backend::{
    DeviceDrawnFrame, DrawableAcquisition, DrawablePresent, DrawableTarget, GpuBackend, GpuDevice, MetalFrameReport, MetalFrameTimestamps,
    SpatialReader, SurfaceSession,
};
pub use frame::{DrawnFrame, FrameCompletion, FrameParameters, FrameProfile, FrameProgress, GpuError};
pub use generation::{DeviceGeneration, DeviceNotice, DeviceNotifier};
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use metal_backend::{MetalBackend, MetalDrawableTarget, MetalGpuDevice, MetalSurfaceSession, capture};
#[cfg(target_os = "linux")]
pub use octara_render_vulkan::{DmaBufFrame, DmaBufOrder, import_dma_buf};
pub use readback::{CaptureOutput, CaptureWriter, StagedCapture};
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
pub use vulkan_backend::{VulkanBackend, VulkanDrawableTarget, VulkanGpuDevice, VulkanSurfaceSession, capture};
