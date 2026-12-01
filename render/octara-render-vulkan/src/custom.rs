//! Vulkan implementations of the backend-neutral custom paint descriptors.

mod backdrop;
mod canvas;
mod external;

pub(crate) use backdrop::{BackdropChanges, BackdropFrame, BackdropSource, Backdrops};
pub(crate) use canvas::{Cache, Outputs};
pub use canvas::{VulkanPass, VulkanPassEncoder};
pub(crate) use external::FrameTextures;
pub use external::{DmaBufImage, DmaBufTimeline, external_texture_from_dma_buf};
