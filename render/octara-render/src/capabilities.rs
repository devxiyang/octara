//! Validation shared by native device initialization and GPU smoke tests.

use octara_core::model::diagnostics::{Diagnostic, codes};

/// The native GPU initialization error retained by hosts and inspection tools.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsupportedGpuHardware(pub Diagnostic);

impl std::fmt::Display for UnsupportedGpuHardware {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.0.code, self.0.message)
    }
}

impl std::error::Error for UnsupportedGpuHardware {}

impl UnsupportedGpuHardware {
    pub fn new(reason: impl Into<String>) -> Self {
        Self(Diagnostic::new(&codes::UNSUPPORTED_GPU_HARDWARE, reason))
    }
}
