//! Apple7 frame rendering through the Metal 4 and Metal 3.2 submission APIs.

#![cfg(any(target_os = "macos", target_os = "ios"))]

mod assets;
mod context;
mod direct;
mod external;
mod media;
mod residency;
mod submit;
mod surface;
mod target;

pub use context::GpuContext;
pub use direct::{
    MappedMetalFrame, MappedMetalFrameWriter, MetalCustomCapabilities, MetalCustomCompute, MetalCustomGraphics, MetalCustomPass,
    MetalCustomPassContext, MetalDirectFrameStats, MetalFrameSession,
};
pub use external::{
    MetalTextureCache, MetalTextureFence, external_texture_from_iosurface, external_texture_from_iosurface_with_fence,
    external_texture_from_metal, external_texture_from_metal_with_fence, publish_metal_texture_frame,
};
pub use submit::{SubmitBackend, SubmitTiming};
pub use surface::{MetalDrawableTarget, MetalFrameReport, MetalFrameTimestamps, MetalSurface};

use octara_core::model::diagnostics::{Diagnostic, codes};
use std::fmt;

/// An initialization, command recording, or readback failure reported by Metal.
#[derive(Clone, Debug)]
pub enum MetalError {
    Diagnostic(Diagnostic),
    Backend(String),
}

impl MetalError {
    pub fn diagnostic(&self) -> Option<&Diagnostic> {
        match self {
            Self::Diagnostic(diagnostic) => Some(diagnostic),
            Self::Backend(_) => None,
        }
    }

    fn unsupported(message: impl Into<String>) -> Self {
        Self::Diagnostic(Diagnostic::new(&codes::UNSUPPORTED_GPU_HARDWARE, message))
    }
}

impl From<&str> for MetalError {
    fn from(message: &str) -> Self {
        Self::Backend(message.to_owned())
    }
}

impl From<String> for MetalError {
    fn from(message: String) -> Self {
        Self::Backend(message)
    }
}

impl fmt::Display for MetalError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Diagnostic(diagnostic) => write!(formatter, "{} {}", diagnostic.code, diagnostic.message),
            Self::Backend(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for MetalError {}
