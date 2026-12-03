//! Concrete Metal 4 adapters for the shared frame encoder.

use super::{Compute, Event, Metal4Frame, ResidentSet, bindings::Table};
use crate::{
    MetalError,
    submit::{Buffer, ComputeEncoder, ComputePipeline, Fence, FrameEncoder, RenderEncoder, RenderPipeline, Texture, TextureUpload},
};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use std::{
    cell::{Cell, Ref},
    ptr,
};

const COMPUTE_STAGES: MTLStages = MTLStages::Dispatch.union(MTLStages::Blit);
const COLOR_STAGES: MTLStages = MTLStages::Vertex.union(MTLStages::Fragment);
type NativeRender = ProtocolObject<dyn MTL4RenderCommandEncoder>;

impl Metal4Frame<'_> {
    fn compute_encoder(&self) -> Result<Ref<'_, Compute>, MetalError> {
        if self.compute.borrow().is_none() {
            let encoder = self.slot.command.computeCommandEncoder().ok_or("Could not begin a Metal 4 compute encoder")?;
            self.slot.compute.clear();
            encoder.setArgumentTable(Some(self.slot.compute.native()));
            *self.compute.borrow_mut() = Some(encoder);
        }
        Ok(Ref::map(self.compute.borrow(), |encoder| encoder.as_deref().expect("Metal 4 compute encoder")))
    }
}

impl<'window> FrameEncoder for Metal4Frame<'window> {
    type Compute<'a>
        = Metal4Compute<'a, 'window>
    where
        Self: 'a;
    type Render<'a>
        = Metal4Render<'a, 'window>
    where
        Self: 'a;

    fn compute(&self) -> Result<Self::Compute<'_>, MetalError> {
        Ok(Metal4Compute { frame: self, encoder: self.compute_encoder()? })
    }

    fn render(&self, pass: &MTLRenderPassDescriptor) -> Result<Self::Render<'_>, MetalError> {
        self.end_compute();
        let descriptor = &self.slot.pass;
        let depth = pass.depthAttachment();
        descriptor.setDepthAttachment(Some(&depth));
        descriptor.setRenderTargetWidth(pass.renderTargetWidth());
        descriptor.setRenderTargetHeight(pass.renderTargetHeight());
        descriptor.setRenderTargetArrayLength(pass.renderTargetArrayLength());
        // Keep the validated sample count used by the shared pass descriptor.
        unsafe { descriptor.setDefaultRasterSampleCount(pass.defaultRasterSampleCount()) };
        // The shared compositor uses color slot zero in every render pass.
        let (source, target) =
            unsafe { (pass.colorAttachments().objectAtIndexedSubscript(0), descriptor.colorAttachments().objectAtIndexedSubscript(0)) };
        let texture = source.texture();
        let resolve = source.resolveTexture();
        target.setTexture(texture.as_deref());
        target.setResolveTexture(resolve.as_deref());
        target.setLoadAction(source.loadAction());
        target.setStoreAction(source.storeAction());
        target.setClearColor(source.clearColor());
        let encoder = self.slot.command.renderCommandEncoderWithDescriptor(descriptor).ok_or("Could not begin a Metal 4 render encoder")?;
        for table in [&self.slot.vertex, &self.slot.fragment] {
            table.clear();
        }
        Ok(Metal4Render { frame: self, encoder, bound: Cell::new(MTLRenderStages::empty()) })
    }

    fn copy_texture(&self, texture: &Texture, pixels: &Buffer, size: MTLSize, row: usize, bytes: usize) -> Result<(), MetalError> {
        let compute = self.compute_encoder()?;
        compute.barrierAfterQueueStages_beforeStages_visibilityOptions(COLOR_STAGES, MTLStages::Blit, MTL4VisibilityOptions::Device);
        compute.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
            COMPUTE_STAGES,
            MTLStages::Blit,
            MTL4VisibilityOptions::Device,
        );
        // Offscreen capture supplies a valid texture extent and aligned row pitch.
        unsafe {
            compute.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
                texture, 0, 0, MTLOrigin { x: 0, y: 0, z: 0 }, size, pixels, 0, row, bytes,
            )
        };
        Ok(())
    }

    fn upload_textures(&self, staging: &Buffer, uploads: &[TextureUpload<'_>], fence: &Fence) -> Result<(), MetalError> {
        let encoder = self.compute_encoder()?;
        encoder.barrierAfterQueueStages_beforeStages_visibilityOptions(MTLStages::Fragment, MTLStages::Blit, MTL4VisibilityOptions::Device);
        self.keep_resource(ProtocolObject::from_ref(staging));
        for upload in uploads {
            // SAFETY: The atlas owns the destination rectangle and staging holds every padded source row.
            unsafe {
                encoder.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                    staging, upload.offset, upload.row, upload.row * upload.size.height, upload.size, upload.texture, 0, 0, upload.origin,
                );
            }
        }
        encoder.updateFence_afterEncoderStages(fence, MTLStages::Blit);
        Ok(())
    }

    fn generate_mipmaps(&self, texture: &Texture, _: Option<&Fence>) -> Result<(), MetalError> {
        let compute = self.compute_encoder()?;
        compute.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
            COMPUTE_STAGES,
            MTLStages::Blit,
            MTL4VisibilityOptions::Device,
        );
        // The caller supplies a mipmapped texture with its base image initialized.
        unsafe { compute.generateMipmapsForTexture(texture) };
        Ok(())
    }

    fn keep_resource(&self, allocation: &ProtocolObject<dyn MTLAllocation>) {
        self.retain_allocation(allocation);
    }

    fn use_residency(&self, residency: &ResidentSet) {
        self.slot.command.useResidencySet(residency);
    }

    fn wait_event(&self, event: &Event, value: u64) {
        self.slot.flight.wait_event(event, value);
    }

    fn signal_event(&self, event: &Event, value: u64) {
        self.slot.flight.signal_event(event, value);
    }
}

pub(crate) struct Metal4Compute<'a, 'window> {
    frame: &'a Metal4Frame<'window>,
    encoder: Ref<'a, Compute>,
}

impl ComputeEncoder for Metal4Compute<'_, '_> {
    fn set_pipeline(&self, pipeline: &ComputePipeline) {
        self.encoder.setComputePipelineState(pipeline);
    }

    fn set_buffer(&self, index: usize, buffer: &Buffer, offset: usize) {
        self.frame.slot.compute.buffer(index, buffer, offset);
    }

    fn set_texture(&self, index: usize, texture: &Texture) {
        self.frame.slot.compute.texture(index, texture);
    }

    fn set_bytes(&self, index: usize, bytes: &[u8]) {
        self.frame.bind_constant(&self.frame.slot.compute, index, bytes);
    }

    fn dispatch_threads(&self, grid: MTLSize, group: MTLSize) {
        if self.frame.valid() {
            self.encoder.dispatchThreads_threadsPerThreadgroup(grid, group);
        }
    }

    fn barrier(&self, _scope: MTLBarrierScope) {
        self.encoder.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
            COMPUTE_STAGES,
            COMPUTE_STAGES,
            MTL4VisibilityOptions::Device,
        );
    }

    fn wait_fence(&self, fence: &Fence) {
        if self.frame.slot.fences.borrow().contains(&ptr::from_ref(fence).addr()) {
            self.barrier(MTLBarrierScope::Buffers);
        } else {
            self.encoder.waitForFence_beforeEncoderStages(fence, COMPUTE_STAGES);
        }
    }

    fn update_fence(&self, fence: &Fence) {
        let id = ptr::from_ref(fence).addr();
        let mut fences = self.frame.slot.fences.borrow_mut();
        if !fences.contains(&id) {
            fences.push(id);
        }
        self.encoder.updateFence_afterEncoderStages(fence, COMPUTE_STAGES);
    }

    fn finish(self) {}
}

pub(crate) struct Metal4Render<'a, 'window> {
    frame: &'a Metal4Frame<'window>,
    encoder: Retained<NativeRender>,
    bound: Cell<MTLRenderStages>,
}

impl Metal4Render<'_, '_> {
    fn associate(&self, table: &Table, stage: MTLRenderStages) {
        let bound = self.bound.get();
        if !bound.contains(stage) {
            self.encoder.setArgumentTable_atStages(table.native(), stage);
            self.bound.set(bound | stage);
        }
    }
}

impl RenderEncoder for Metal4Render<'_, '_> {
    fn set_pipeline(&self, pipeline: &RenderPipeline) {
        self.encoder.setRenderPipelineState(pipeline);
    }

    fn set_depth(&self, state: &ProtocolObject<dyn MTLDepthStencilState>) {
        self.encoder.setDepthStencilState(Some(state));
    }

    fn set_vertex_buffer(&self, index: usize, buffer: &Buffer, offset: usize) {
        let table = &self.frame.slot.vertex;
        table.buffer(index, buffer, offset);
        self.associate(table, MTLRenderStages::Vertex);
    }

    fn set_viewport(&self, viewport: MTLViewport) {
        self.encoder.setViewport(viewport);
    }

    fn set_scissor(&self, scissor: MTLScissorRect) {
        self.encoder.setScissorRect(scissor);
    }

    fn set_fragment_bytes(&self, index: usize, bytes: &[u8]) {
        let table = &self.frame.slot.fragment;
        self.frame.bind_constant(table, index, bytes);
        self.associate(table, MTLRenderStages::Fragment);
    }

    fn set_fragment_buffer(&self, index: usize, buffer: &Buffer, offset: usize) {
        let table = &self.frame.slot.fragment;
        table.buffer(index, buffer, offset);
        self.associate(table, MTLRenderStages::Fragment);
    }

    fn set_fragment_texture(&self, index: usize, texture: &Texture) {
        let table = &self.frame.slot.fragment;
        table.texture(index, texture);
        self.associate(table, MTLRenderStages::Fragment);
    }

    fn set_vertex_bytes(&self, index: usize, bytes: &[u8]) {
        let table = &self.frame.slot.vertex;
        self.frame.bind_constant(table, index, bytes);
        self.associate(table, MTLRenderStages::Vertex);
    }

    fn draw_triangles(&self, vertices: usize) {
        if self.frame.valid() {
            // Octara's procedural triangle vertices do not use a vertex stream.
            unsafe { self.encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, vertices) };
        }
    }

    fn draw_instances(&self, vertices: usize, first: usize, count: usize) {
        if self.frame.valid() {
            // The frame shader builds its vertices and instances from the draw stream.
            unsafe {
                self.encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                    MTLPrimitiveType::Triangle,
                    0,
                    vertices,
                    count,
                    first,
                )
            };
        }
    }

    fn wait_fence(&self, fence: &Fence, stages: MTLRenderStages) {
        self.encoder.waitForFence_beforeEncoderStages(fence, stage_mask(stages));
    }

    fn update_fence(&self, fence: &Fence, stages: MTLRenderStages) {
        self.encoder.updateFence_afterEncoderStages(fence, stage_mask(stages));
    }

    fn finish(self) {}
}

impl Drop for Metal4Render<'_, '_> {
    fn drop(&mut self) {
        self.encoder.endEncoding();
    }
}

fn stage_mask(stages: MTLRenderStages) -> MTLStages {
    // Both submission APIs use the same vertex and fragment stage bits.
    MTLStages::from_bits_retain(stages.bits())
}
