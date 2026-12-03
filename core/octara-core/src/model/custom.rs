//! Backend-neutral authoring descriptors for shaders and offscreen passes.

mod compute;
pub use compute::{CustomComputePass, IndirectDrawKind, IndirectDrawSpec};

use crate::model::{backdrop::BackdropFilter, paint::PaintProgram};
use std::any::{Any, TypeId};
use std::hash::{Hash, Hasher};

/// An artifact compiled for the application's target by `octara_shader!`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShaderArtifact {
    Metal(&'static str),
    SpirV(SpirVModule),
    Hlsl(&'static str),
    Wgsl(&'static str),
}

/// The Octara fragment interface carried by a Vulkan shader.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum SpirVEntry {
    /// The `octara_material_fragment` entry uses the packed draw bindings.
    Material,
    /// The `octara_backdrop_fragment` entry samples the cropped painter prefix.
    Backdrop,
}

/// Precompiled SPIR-V in one of Octara's Vulkan fragment interfaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpirVModule {
    words: &'static [u32],
    entry: SpirVEntry,
}

impl SpirVModule {
    /// Records the shader validation guaranteed by the author or a compile-time tool.
    ///
    /// # Safety
    ///
    /// `words` must be valid SPIR-V for the Vulkan 1.3 features enabled by
    /// Octara. The named fragment entry point, stage inputs and outputs, and
    /// resource bindings must follow the Octara ABI selected by `entry`.
    /// Use `octara_shader!` to compile and validate the corresponding WGSL
    /// callable.
    pub const unsafe fn new_unchecked(words: &'static [u32], entry: SpirVEntry) -> Self {
        Self { words, entry }
    }

    pub const fn words(self) -> &'static [u32] {
        self.words
    }

    pub const fn entry(self) -> SpirVEntry {
        self.entry
    }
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

    /// The source used by the Metal renderer, including an active developer patch.
    #[inline]
    pub fn metal_source(&self) -> Option<&str> {
        #[cfg(all(debug_assertions, feature = "live-shaders"))]
        if let Some(live) = &self.live {
            return live.artifact.metal();
        }
        match self.artifact {
            ShaderArtifact::Metal(source) => Some(source),
            _ => None,
        }
    }

    /// The source used by the portable renderer, including an active developer patch.
    #[inline]
    pub fn wgsl_source(&self) -> Option<&str> {
        #[cfg(all(debug_assertions, feature = "live-shaders"))]
        if let Some(live) = &self.live {
            return live.artifact.wgsl();
        }
        match self.artifact {
            ShaderArtifact::Wgsl(source) => Some(source),
            _ => None,
        }
    }

    /// The fragment module used by Vulkan, including an active developer patch.
    #[inline]
    pub fn spirv_source(&self) -> Option<(&[u32], SpirVEntry)> {
        #[cfg(all(debug_assertions, feature = "live-shaders"))]
        if let Some(live) = &self.live {
            return live.artifact.spirv();
        }
        match self.artifact {
            ShaderArtifact::SpirV(module) => Some((module.words(), module.entry())),
            _ => None,
        }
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

    let (tag, bytes) = match artifact {
        ShaderArtifact::Metal(source) => (0, source.as_bytes()),
        ShaderArtifact::Wgsl(source) => (1, source.as_bytes()),
        ShaderArtifact::Hlsl(source) => (2, source.as_bytes()),
        ShaderArtifact::SpirV(module) => {
            let words = module.words();
            let mut hash = OFFSET ^ (3 | ((module.entry() as u64) << 8));
            let mut i = 0;
            while i < words.len() {
                hash = (hash ^ words[i] as u64).wrapping_mul(PRIME);
                i += 1;
            }
            return hash;
        }
    };
    let mut hash = OFFSET ^ tag;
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
