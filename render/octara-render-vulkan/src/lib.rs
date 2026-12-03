//! Vulkan 1.3 submission, persistent scene storage, and offscreen capture.

#![cfg(any(target_os = "linux", target_os = "windows", target_os = "android"))]
#![deny(unsafe_op_in_unsafe_fn)]

mod assets;
mod capabilities;
mod context;
mod dgc;
#[cfg(target_os = "linux")]
mod dma_buf;
mod extensions;
mod frame;
mod glyphs;
mod image_heap;
mod media;
mod memory;
mod native_surface;
mod pipelines;
mod prefix;
mod scene;
mod surface;
mod window;

pub use capabilities::{Adapter, FrameCapabilities, Probe};
pub use context::{GpuContext, Submission};
#[cfg(target_os = "linux")]
pub use dma_buf::{DmaBufFrame, DmaBufOrder, DmaBufPlane, DmaBufVideoFormat, DmaBufVideoFrame, import_dma_buf, import_video_dma_buf};
pub use frame::{MappedVulkanFrame, MappedVulkanFrameWriter, VulkanCustomPass, VulkanCustomPassContext, VulkanFrameCapture};
pub use native_surface::{VulkanDrawableTarget, VulkanSurface, capture_picture};
pub use surface::{AcquiredImage, Surface};
pub use window::{FrameParameters, Readback, SubmittedFrame, WindowGpuState, capture, capture_frame};

use ash::vk;
use octara_core::model::diagnostics::Diagnostic;

#[derive(Debug)]
pub enum VulkanError {
    Unsupported(Diagnostic),
    Driver(vk::Result),
    OutOfDate,
    Busy,
    Invalid(&'static str),
    Extension(String),
}

impl std::fmt::Display for VulkanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(diagnostic) => write!(f, "{}: {}", diagnostic.code, diagnostic.message),
            Self::Driver(status) => write!(f, "Vulkan returned {status:?}"),
            Self::OutOfDate => f.write_str("the Vulkan swapchain must be reconfigured"),
            Self::Busy => f.write_str("the window already has a Vulkan submission pending"),
            Self::Invalid(reason) => f.write_str(reason),
            Self::Extension(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for VulkanError {}

impl VulkanError {
    pub fn device_lost(&self) -> bool {
        matches!(self, Self::Driver(vk::Result::ERROR_DEVICE_LOST))
    }
}

impl From<vk::Result> for VulkanError {
    fn from(status: vk::Result) -> Self {
        match status {
            vk::Result::ERROR_OUT_OF_DATE_KHR => Self::OutOfDate,
            _ => Self::Driver(status),
        }
    }
}

impl From<Diagnostic> for VulkanError {
    fn from(diagnostic: Diagnostic) -> Self {
        Self::Unsupported(diagnostic)
    }
}
