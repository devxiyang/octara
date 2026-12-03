//! Operations shared by both submission shells.

use crate::{
    MetalError,
    extensions::{ProfileStage, Profiler},
};
use objc2::runtime::ProtocolObject;
use objc2_metal::*;

pub(crate) type Buffer = ProtocolObject<dyn MTLBuffer>;
pub(crate) type Texture = ProtocolObject<dyn MTLTexture>;
pub(crate) type Fence = ProtocolObject<dyn MTLFence>;
pub(crate) type ComputePipeline = ProtocolObject<dyn MTLComputePipelineState>;
pub(crate) type RenderPipeline = ProtocolObject<dyn MTLRenderPipelineState>;

#[derive(Clone, Copy)]
pub(crate) enum RenderProfile {
    Color,
    Glyphs,
}

pub(crate) trait FrameEncoder {
    type Compute<'a>: ComputeEncoder
    where
        Self: 'a;
    type Render<'a>: RenderEncoder
    where
        Self: 'a;

    fn compute(&self, profile: Option<&Profiler>, stage: ProfileStage) -> Result<Self::Compute<'_>, MetalError>;
    fn render(
        &self,
        pass: &MTLRenderPassDescriptor,
        profile: Option<&Profiler>,
        stage: RenderProfile,
    ) -> Result<Self::Render<'_>, MetalError>;
    fn copy_texture(&self, texture: &Texture, pixels: &Buffer, size: MTLSize, row: usize, bytes: usize) -> Result<(), MetalError>;
    fn generate_mipmaps(&self, texture: &Texture, after: Option<&Fence>) -> Result<(), MetalError>;
    fn keep_resource(&self, _allocation: &ProtocolObject<dyn MTLAllocation>) {}
    fn use_residency(&self, residency: &ProtocolObject<dyn MTLResidencySet>);
    fn wait_event(&self, event: &ProtocolObject<dyn MTLSharedEvent>, value: u64);
    fn signal_event(&self, event: &ProtocolObject<dyn MTLSharedEvent>, value: u64);
}

pub(crate) trait ComputeEncoder {
    fn set_pipeline(&self, pipeline: &ComputePipeline);
    fn set_buffer(&self, index: usize, buffer: &Buffer, offset: usize);
    fn set_texture(&self, index: usize, texture: &Texture);
    fn set_bytes(&self, index: usize, bytes: &[u8]);
    fn dispatch_threads(&self, grid: MTLSize, group: MTLSize);
    fn dispatch_groups(&self, grid: MTLSize, group: MTLSize);
    fn dispatch_indirect(&self, buffer: &Buffer, offset: usize, group: MTLSize);
    fn barrier(&self, scope: MTLBarrierScope);
    fn wait_fence(&self, fence: &Fence);
    fn update_fence(&self, fence: &Fence);
    fn finish(self);
}

pub(crate) trait RenderEncoder {
    fn wait_for_queue_texture_reads(&self) {}
    fn sample_texture(&self, _texture: &Texture) {}

    fn set_pipeline(&self, pipeline: &RenderPipeline);
    fn set_depth(&self, state: &ProtocolObject<dyn MTLDepthStencilState>);
    fn set_vertex_buffer(&self, index: usize, buffer: &Buffer, offset: usize);
    fn set_viewport(&self, viewport: MTLViewport);
    fn set_scissor(&self, scissor: MTLScissorRect);
    fn set_fragment_bytes(&self, index: usize, bytes: &[u8]);
    fn set_fragment_buffer(&self, index: usize, buffer: &Buffer, offset: usize);
    fn set_fragment_texture(&self, index: usize, texture: &Texture);
    fn set_vertex_bytes(&self, index: usize, bytes: &[u8]);
    fn set_tile_bytes(&self, index: usize, bytes: &[u8]);
    fn set_object_bytes(&self, index: usize, bytes: &[u8]);
    fn set_mesh_bytes(&self, index: usize, bytes: &[u8]);
    fn set_tile_memory(&self, index: usize, offset: usize, size: usize);
    fn draw_triangles(&self, vertices: usize);
    fn draw_instances(&self, vertices: usize, first: usize, count: usize);
    fn draw_indirect(&self, buffer: &Buffer, offset: usize);
    fn draw_mesh(&self, groups: MTLSize, objects: MTLSize, meshes: MTLSize);
    fn dispatch_tile(&self, size: MTLSize);
    fn execute_icb(&self, commands: &ProtocolObject<dyn MTLIndirectCommandBuffer>, range: &Buffer, offset: usize);
    fn wait_fence(&self, fence: &Fence, stages: MTLRenderStages);
    fn update_fence(&self, fence: &Fence, stages: MTLRenderStages);
    fn finish(self);
}
