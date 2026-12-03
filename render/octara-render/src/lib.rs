//! Cross-backend frame records, GPU scene memory, and extension contracts.

pub mod abi;
pub mod bitmap;
pub mod capabilities;
pub mod curves;
pub mod device;
pub mod extensions;
pub mod frame;
pub mod pages;
pub mod pixels;
pub mod presentation;

pub use abi::GPU_SCENE_ABI_VERSION;
pub use pages::GpuScene;
pub use pixels::OutputColor;

pub mod video;

#[cfg(feature = "software")]
pub mod software;

#[cfg(feature = "cjk-fonts")]
pub mod fonts;
