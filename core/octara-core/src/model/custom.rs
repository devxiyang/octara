//! Backend-neutral authoring descriptors for shaders and offscreen passes.

mod compute;
pub use compute::CustomComputePass;

use crate::model::{backdrop::BackdropFilter, paint::PaintProgram};
use std::any::{Any, TypeId};
use std::hash::{Hash, Hasher};

/// A WebGPU shader callable compiled by `octara_shader!`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShaderArtifact {
    Wgsl(&'static str),
}

/// A fragment shader for a box with its normal coverage and clipping.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(all(debug_assertions, feature = "live-shaders")), derive(Copy))]
pub struct ShaderMaterial {
    artifact: ShaderArtifact,
    identity: u64,
    uses_time: bool,
    #[cfg(all(debug_assertions, feature = "live-shaders"))]
    live: Option<std::sync::Arc<live::LiveShader>>,
}

impl ShaderMaterial {
    pub const fn new(artifact: ShaderArtifact) -> Self {
        Self {
            artifact,
            identity: fingerprint(artifact),
            uses_time: false,
            #[cfg(all(debug_assertions, feature = "live-shaders"))]
            live: None,
        }
    }

    /// Samples the frame clock and dirties this material's visible bounds while displayed.
    pub const fn animated(mut self) -> Self {
        self.uses_time = true;
        self
    }

    pub const fn uses_time(&self) -> bool {
        self.uses_time
    }

    /// The artifact embedded by the application.
    pub const fn artifact(&self) -> ShaderArtifact {
        self.artifact
    }

    /// The WebGPU callable, including an active developer patch.
    #[inline]
    pub fn wgsl_source(&self) -> Option<&str> {
        #[cfg(all(debug_assertions, feature = "live-shaders"))]
        if let Some(live) = &self.live {
            return Some(live.artifact.wgsl());
        }
        let ShaderArtifact::Wgsl(source) = self.artifact;
        Some(source)
    }

    #[doc(hidden)]
    #[inline]
    #[allow(clippy::clone_on_copy)]
    pub fn retain(&self) -> Self {
        self.clone()
    }

    /// Whether this revision is owned by the development session.
    #[doc(hidden)]
    #[inline]
    pub fn is_live_patch(&self) -> bool {
        #[cfg(all(debug_assertions, feature = "live-shaders"))]
        {
            self.live.is_some()
        }
        #[cfg(not(all(debug_assertions, feature = "live-shaders")))]
        false
    }

    /// Previous shader attempted if the driver rejects the current developer patch.
    #[doc(hidden)]
    #[inline]
    pub fn previous_patch(&self) -> Option<&Self> {
        #[cfg(all(debug_assertions, feature = "live-shaders"))]
        if let Some(live) = &self.live {
            return Some(&live.previous);
        }
        None
    }

    /// Records that the renderer accepted this shader on the device.
    #[doc(hidden)]
    #[inline]
    pub fn mark_patch_prepared(&self) {
        #[cfg(all(debug_assertions, feature = "live-shaders"))]
        if let Some(live) = &self.live {
            live.mark_prepared();
        }
    }

    /// Records a driver rejection for this shader, preserving any prior successful preparation.
    #[doc(hidden)]
    #[inline]
    pub fn mark_patch_rejected(&self) {
        #[cfg(all(debug_assertions, feature = "live-shaders"))]
        if let Some(live) = &self.live {
            live.mark_rejected();
        }
    }

    /// Tries each applicable compiled shader, keeping the last accepted source on a driver error.
    #[doc(hidden)]
    pub fn prepare_patch<T, E>(&self, mut prepare: impl FnMut(&Self) -> Result<T, E>) -> Result<T, E> {
        let mut candidate = self;
        loop {
            match prepare(candidate) {
                Ok(prepared) => {
                    candidate.mark_patch_prepared();
                    return Ok(prepared);
                }
                Err(error) => {
                    candidate.mark_patch_rejected();
                    candidate = candidate.previous_patch().ok_or(error)?;
                }
            }
        }
    }
}

#[cfg(all(debug_assertions, feature = "live-shaders"))]
mod live;
#[cfg(all(debug_assertions, feature = "live-shaders"))]
#[doc(hidden)]
pub use live::LiveShaderArtifact;

impl Hash for ShaderMaterial {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.identity);
        state.write_u8(u8::from(self.uses_time));
    }
}

const fn fingerprint(artifact: ShaderArtifact) -> u64 {
    const PRIME: u64 = 0x100000001b3;
    const OFFSET: u64 = 0xcbf29ce484222325;

    let ShaderArtifact::Wgsl(source) = artifact;
    let bytes = source.as_bytes();
    let mut hash = OFFSET ^ 1;
    let mut i = 0;
    while i < bytes.len() {
        hash = (hash ^ bytes[i] as u64).wrapping_mul(PRIME);
        i += 1;
    }
    hash
}

impl From<ShaderMaterial> for PaintProgram {
    fn from(material: ShaderMaterial) -> Self {
        Self::new(material)
    }
}

/// A built-in filter or a shader that samples the painter prefix behind a box.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(not(all(debug_assertions, feature = "live-shaders")), derive(Copy))]
pub enum BackdropEffect {
    Builtin(BackdropFilter),
    Shader(ShaderMaterial),
}

impl From<BackdropEffect> for PaintProgram {
    fn from(effect: BackdropEffect) -> Self {
        Self::new(effect)
    }
}

/// Controls when an offscreen pass may reuse previously submitted pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CustomPassMode {
    Volatile,
    Retained,
}

/// An offscreen pass with optional backend-specific encoders.
///
/// Octara owns the target. Retained encoders draw deterministic pixels for the box size,
/// scale, and frozen input. Publish a new input version when their pixels change.
pub struct CustomPass {
    mode: CustomPassMode,
    compute: Option<CustomComputePass>,
    backends: Vec<Box<dyn Any + Send + Sync>>,
}

impl CustomPass {
    pub fn new(mode: CustomPassMode) -> Self {
        Self { mode, compute: None, backends: Vec::new() }
    }

    /// Supplies an optional dispatch contract to the registered scoped encoder.
    pub fn with_compute(mut self, compute: CustomComputePass) -> Self {
        self.compute = Some(compute);
        self
    }

    pub fn compute(&self) -> Option<CustomComputePass> {
        self.compute
    }

    /// Registers a backend's scoped encoder. Registration replaces a prior binding of its type.
    pub fn with_backend<T: Any + Send + Sync>(mut self, backend: T) -> Self {
        let binding = Box::new(backend);
        if let Some(entry) = self.backends.iter_mut().find(|entry| (**entry).as_ref().type_id() == TypeId::of::<T>()) {
            *entry = binding;
        } else {
            self.backends.push(binding);
        }
        self
    }

    pub fn mode(&self) -> CustomPassMode {
        self.mode
    }

    pub fn backend<T: Any>(&self) -> Option<&T> {
        self.backends.iter().find_map(|binding| binding.downcast_ref())
    }
}

impl From<CustomPass> for PaintProgram {
    fn from(pass: CustomPass) -> Self {
        Self::new(pass)
    }
}

/// Composes accepted previous pixels with the newly drawn region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionEffect {
    Crossfade,
}

impl From<TransitionEffect> for PaintProgram {
    fn from(effect: TransitionEffect) -> Self {
        Self::new(effect)
    }
}
