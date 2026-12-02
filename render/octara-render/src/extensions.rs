//! Public contracts for command hooks that share the active GPU scene.

use crate::abi::{GPU_SCENE_ABI_VERSION, SceneRoot};

/// A GPU allocation registered with the device's residency and retirement tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GpuBufferHandle {
    pub slot: u32,
    pub generation: u32,
}

/// A texture slot in the shared bindless table.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BindlessTextureHandle(pub u32);

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MaterialId(pub u32);

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MeshPipelineId(pub u32);

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ComputePipelineId(pub u32);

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
    fn fragment(&self) -> ShaderEntry<'_>;
    fn tile(&self) -> Option<ShaderEntry<'_>>;
}

pub trait GpuMeshExtension {
    fn id(&self) -> MeshPipelineId;
    fn object(&self) -> Option<ShaderEntry<'_>>;
    fn mesh(&self) -> ShaderEntry<'_>;
    fn fragment(&self) -> ShaderEntry<'_>;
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
