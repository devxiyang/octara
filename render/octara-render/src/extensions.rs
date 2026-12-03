//! Public contracts for command hooks that share the active GPU scene.
//!
//! Shader entries use the generated scene ABI and an eight-byte root pointer.
//! Register the compiled native binaries on the GPU context before updating a window
//! that refers to the corresponding IDs. Material and mesh bindings author ordinary
//! scene primitives through `PaintProgram`.

use crate::abi::{GPU_SCENE_ABI_VERSION, SceneRoot};
use octara_core::model::paint::PaintProgram;

/// A GPU allocation registered with the device's residency and retirement tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GpuBufferHandle {
    pub slot: u32,
    pub generation: u32,
}

/// A texture slot in the active scene's resident bindless table.
///
/// Resolve an index again after replacing the window's scene textures.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BindlessTextureHandle(pub u32);

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
/// Native material identifier. Metal supports identifiers in the range 0 through 63.
pub struct MaterialId(pub u32);

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MeshPipelineId(pub u32);

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ComputePipelineId(pub u32);

/// Binds an authored paint site to a native material registered on the GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaterialBinding {
    pub id: MaterialId,
    pub tile: bool,
}

impl From<MaterialBinding> for PaintProgram {
    fn from(binding: MaterialBinding) -> Self {
        Self::new(binding)
    }
}

/// Binds an authored paint site to a native mesh pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeshBinding(pub MeshPipelineId);

impl From<MeshBinding> for PaintProgram {
    fn from(binding: MeshBinding) -> Self {
        Self::new(binding)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ComputePhase {
    PreCull,
    PreRender,
}

#[derive(Clone, Copy, Debug)]
pub enum ShaderBinary<'a> {
    MetalLibrary(&'a [u8]),
    Spirv(&'a [u32]),
}

#[derive(Clone, Copy, Debug)]
pub struct ShaderEntry<'a> {
    pub binary: ShaderBinary<'a>,
    pub entry: &'a str,
    pub scene_abi: u64,
}

impl ShaderEntry<'_> {
    pub fn validate_abi(self) -> Result<(), AbiMismatch> {
        if self.scene_abi == GPU_SCENE_ABI_VERSION {
            Ok(())
        } else {
            Err(AbiMismatch { shader: self.scene_abi, engine: GPU_SCENE_ABI_VERSION })
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AbiMismatch {
    pub shader: u64,
    pub engine: u64,
}

impl std::fmt::Display for AbiMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GPU scene shader ABI {:#018x} differs from engine ABI {:#018x}", self.shader, self.engine)
    }
}

impl std::error::Error for AbiMismatch {}

#[derive(Clone, Copy, Debug)]
pub struct ComputeDispatch<'a> {
    pub pipeline: ComputePipelineId,
    pub workgroups: [u32; 3],
    pub threads_per_workgroup: [u32; 3],
    /// Metal binds these after the scene root. Vulkan binds them in set 0, starting at binding 0.
    pub buffers: &'a [GpuBufferHandle],
}

/// Active compute encoder scoped to the engine command stream.
pub trait ComputeContext {
    fn dispatch(&mut self, dispatch: ComputeDispatch<'_>);
}

pub trait GpuComputeExtension {
    fn phase(&self) -> ComputePhase;
    fn encode(&self, scene: &SceneRoot, context: &mut dyn ComputeContext);
}

pub trait GpuMaterialExtension {
    fn id(&self) -> MaterialId;
    /// Uses the renderer's vertex outputs.
    ///
    /// Metal material libraries use `extension_material.metal.h`. Vulkan fragments
    /// receive coordinates at location 1, rounded-clip coordinates at location 2,
    /// per-instance parameters at location 3, and opacity at location 6.
    fn fragment(&self) -> ShaderEntry<'_>;
    /// Optional Metal tile entry point. Its first two buffers contain the scene root
    /// pointer and the primitive reference, respectively.
    fn tile(&self) -> Option<ShaderEntry<'_>>;

    fn blend(&self) -> MaterialBlend {
        MaterialBlend::SourceOver
    }
}

/// Framebuffer output from a native fragment extension.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MaterialBlend {
    /// The pipeline composites premultiplied fragment colors over the destination.
    #[default]
    SourceOver,
    /// The fragment writes the completed pixel. Use this for Metal framebuffer fetch.
    Replace,
}

pub trait GpuMeshExtension {
    fn id(&self) -> MeshPipelineId;
    fn object(&self) -> Option<ShaderEntry<'_>>;
    /// The mesh shader reads the scene through the root pointer and supplies clip-space
    /// positions and depth. Metal also binds the authored primitive reference at buffer 1.
    fn mesh(&self) -> ShaderEntry<'_>;
    fn fragment(&self) -> ShaderEntry<'_>;

    fn dispatch_shape(&self) -> MeshDispatch {
        MeshDispatch::default()
    }
}

/// Grid and local sizes declared by a native mesh shader program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeshDispatch {
    pub threadgroups: [u32; 3],
    pub object_threads: [u32; 3],
    pub mesh_threads: [u32; 3],
}

impl Default for MeshDispatch {
    fn default() -> Self {
        Self { threadgroups: [1; 3], object_threads: [1; 3], mesh_threads: [1; 3] }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlabStats {
    pub segments: u32,
    pub live_pages: u32,
    pub retired_pages: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResidencyStats {
    pub window_bytes: u64,
    pub context_bytes: u64,
    pub texture_slots: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameGpuTimings {
    pub motion_ns: u64,
    pub expand_ns: u64,
    pub cull_ns: u64,
    pub prepare_ns: u64,
    pub render_ns: u64,
}

pub trait GpuProfilerHook {
    fn record(&mut self, frame_index: u64, timings: FrameGpuTimings, slab: SlabStats, residency: ResidencyStats);
}
