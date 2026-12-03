//! Retained Metal command buffers for the Metal 3.2 submission shell.

use super::{
    SubmitFailure, SubmitResult, SubmitStatus, SubmitTiming,
    encoding::{Buffer, ComputeEncoder, ComputePipeline, Fence, FrameEncoder, RenderEncoder, RenderPipeline, Texture, TextureUpload},
};
use crate::{
    MetalError,
    target::{Command, Queue},
};
use block2::RcBlock;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use std::{ptr::NonNull, sync::Mutex};

pub(crate) struct Metal3Frame {
    command: Retained<Command>,
}

impl Metal3Frame {
    pub(crate) fn new(queue: &Queue) -> Result<Self, MetalError> {
        let command = queue.commandBuffer().ok_or("Could not acquire a Metal 3 command buffer")?;
        if !command.retainedReferences() {
            return Err("Metal 3 frame encoding requires a command buffer with retained references".into());
        }
        Ok(Self { command })
    }

    pub(crate) fn finish(self) -> Result<Metal3Prepared, MetalError> {
        Ok(Metal3Prepared { command: self.command })
    }
}

impl FrameEncoder for Metal3Frame {
    type Compute<'a> = Metal3Compute;
    type Render<'a> = Metal3Render;

    fn compute(&self) -> Result<Self::Compute<'_>, MetalError> {
        self.command.computeCommandEncoder().map(Metal3Compute).ok_or_else(|| "Could not begin a Metal 3 compute pass".into())
    }

    fn render(&self, pass: &MTLRenderPassDescriptor) -> Result<Self::Render<'_>, MetalError> {
        self.command
            .renderCommandEncoderWithDescriptor(pass)
            .map(Metal3Render)
            .ok_or_else(|| "Could not begin a Metal 3 render pass".into())
    }

    fn copy_texture(&self, texture: &Texture, pixels: &Buffer, size: MTLSize, row: usize, bytes: usize) -> Result<(), MetalError> {
        let blit = self.command.blitCommandEncoder().ok_or("Could not begin Metal 3 readback")?;
        // The caller provides a correctly sized and aligned readback buffer.
        unsafe {
            blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
                texture, 0, 0, MTLOrigin { x: 0, y: 0, z: 0 }, size, pixels, 0, row, bytes,
            );
        }
        blit.endEncoding();
        Ok(())
    }

    fn upload_textures(&self, staging: &Buffer, uploads: &[TextureUpload<'_>], fence: &Fence) -> Result<(), MetalError> {
        let encoder = self.command.blitCommandEncoder().ok_or("Could not begin Metal glyph upload")?;
        for upload in uploads {
            // SAFETY: The atlas owns the destination rectangle and staging holds every padded source row.
            unsafe {
                encoder.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                    staging, upload.offset, upload.row, upload.row * upload.size.height, upload.size, upload.texture, 0, 0, upload.origin,
                );
            }
        }
        encoder.updateFence(fence);
        encoder.endEncoding();
        Ok(())
    }

    fn generate_mipmaps(&self, texture: &Texture, after: Option<&Fence>) -> Result<(), MetalError> {
        let blit = self.command.blitCommandEncoder().ok_or("Could not begin Metal 3 mipmap generation")?;
        if let Some(fence) = after {
            blit.waitForFence(fence);
        }
        blit.generateMipmapsForTexture(texture);
        blit.endEncoding();
        Ok(())
    }

    fn use_residency(&self, residency: &ProtocolObject<dyn MTLResidencySet>) {
        self.command.useResidencySet(residency);
    }

    fn wait_event(&self, event: &ProtocolObject<dyn MTLSharedEvent>, value: u64) {
        self.command.encodeWaitForEvent_value(ProtocolObject::from_ref(event), value);
    }

    fn signal_event(&self, event: &ProtocolObject<dyn MTLSharedEvent>, value: u64) {
        self.command.encodeSignalEvent_value(ProtocolObject::from_ref(event), value);
    }
}

pub(crate) struct Metal3Prepared {
    command: Retained<Command>,
}

impl Metal3Prepared {
    pub(crate) fn submit(
        &self,
        drawable: Option<&ProtocolObject<dyn MTLDrawable>>,
        transactional: bool,
        completion: Option<impl FnOnce(SubmitResult) + Send + 'static>,
    ) -> Result<(), MetalError> {
        if self.status() != SubmitStatus::Recorded {
            return Err("The Metal 3 command buffer was already submitted".into());
        }
        if let Some(completion) = completion {
            let completion = Mutex::new(Some(completion));
            let handler = RcBlock::new(move |value: NonNull<Command>| {
                // Metal keeps the command buffer alive across the completion callback.
                let command = unsafe { value.as_ref() };
                let callback = completion.lock().expect("Metal 3 completion callback").take();
                if let Some(callback) = callback {
                    callback(command_result(command));
                }
            });
            // Metal copies the block. Its captured callback is safe to call on the completion thread.
            unsafe { self.command.addCompletedHandler(RcBlock::as_ptr(&handler)) };
        }
        self.command.commit();
        if let Some(drawable) = drawable {
            if transactional {
                self.command.waitUntilScheduled();
                if self.status() == SubmitStatus::Failed {
                    return Err(command_failure(&self.command).error.into());
                }
            }
            drawable.present();
        }
        Ok(())
    }

    pub(crate) fn status(&self) -> SubmitStatus {
        match self.command.status() {
            MTLCommandBufferStatus::NotEnqueued => SubmitStatus::Recorded,
            MTLCommandBufferStatus::Completed => SubmitStatus::Completed,
            MTLCommandBufferStatus::Error => SubmitStatus::Failed,
            _ => SubmitStatus::Submitted,
        }
    }

    pub(crate) fn wait(&self) -> Result<SubmitTiming, MetalError> {
        if self.status() == SubmitStatus::Recorded {
            return Err("Cannot wait for a Metal 3 command buffer before submission".into());
        }
        self.command.waitUntilCompleted();
        command_result(&self.command).map_err(|failure| failure.error.into())
    }
}

fn command_result(command: &Command) -> SubmitResult {
    if command.status() == MTLCommandBufferStatus::Completed {
        Ok(SubmitTiming { gpu_start_s: command.GPUStartTime(), gpu_end_s: command.GPUEndTime() })
    } else {
        Err(command_failure(command))
    }
}

fn command_failure(command: &Command) -> SubmitFailure {
    let error = command.error();
    // Metal exports the error domain as a process-lifetime constant.
    let device_removed = error.as_ref().is_some_and(|error| {
        &*error.domain() == unsafe { MTLCommandBufferErrorDomain } && error.code() == MTLCommandBufferError::DeviceRemoved.0 as isize
    });
    let error = error.map_or_else(|| format!("Metal 3 command buffer failed: {:?}", command.status()), |error| error.to_string());
    SubmitFailure { error, device_removed }
}

pub(crate) struct Metal3Compute(Retained<ProtocolObject<dyn MTLComputeCommandEncoder>>);

impl ComputeEncoder for Metal3Compute {
    fn set_pipeline(&self, pipeline: &ComputePipeline) {
        self.0.setComputePipelineState(pipeline);
    }

    fn set_buffer(&self, index: usize, buffer: &Buffer, offset: usize) {
        unsafe { self.0.setBuffer_offset_atIndex(Some(buffer), offset, index) };
    }

    fn set_texture(&self, index: usize, texture: &Texture) {
        unsafe { self.0.setTexture_atIndex(Some(texture), index) };
    }

    fn set_bytes(&self, index: usize, bytes: &[u8]) {
        // Metal copies the supplied bytes before returning.
        unsafe { self.0.setBytes_length_atIndex(NonNull::from(bytes).cast(), bytes.len(), index) };
    }

    fn dispatch_threads(&self, grid: MTLSize, group: MTLSize) {
        self.0.dispatchThreads_threadsPerThreadgroup(grid, group);
    }

    fn barrier(&self, scope: MTLBarrierScope) {
        self.0.memoryBarrierWithScope(scope);
    }

    fn wait_fence(&self, fence: &Fence) {
        self.0.waitForFence(fence);
    }

    fn update_fence(&self, fence: &Fence) {
        self.0.updateFence(fence);
    }

    fn finish(self) {
        self.0.endEncoding();
    }
}

pub(crate) struct Metal3Render(Retained<ProtocolObject<dyn MTLRenderCommandEncoder>>);

impl RenderEncoder for Metal3Render {
    fn sample_texture(&self, texture: &Texture) {
        self.0.useResource_usage_stages(ProtocolObject::from_ref(texture), MTLResourceUsage::Read, MTLRenderStages::Fragment);
    }

    fn set_pipeline(&self, pipeline: &RenderPipeline) {
        self.0.setRenderPipelineState(pipeline);
    }

    fn set_depth(&self, state: &ProtocolObject<dyn MTLDepthStencilState>) {
        self.0.setDepthStencilState(Some(state));
    }

    fn set_vertex_buffer(&self, index: usize, buffer: &Buffer, offset: usize) {
        unsafe { self.0.setVertexBuffer_offset_atIndex(Some(buffer), offset, index) };
    }

    fn set_viewport(&self, viewport: MTLViewport) {
        self.0.setViewport(viewport);
    }

    fn set_scissor(&self, scissor: MTLScissorRect) {
        self.0.setScissorRect(scissor);
    }

    fn set_fragment_bytes(&self, index: usize, bytes: &[u8]) {
        // Metal copies the supplied bytes before returning.
        unsafe { self.0.setFragmentBytes_length_atIndex(NonNull::from(bytes).cast(), bytes.len(), index) };
    }

    fn set_fragment_buffer(&self, index: usize, buffer: &Buffer, offset: usize) {
        unsafe { self.0.setFragmentBuffer_offset_atIndex(Some(buffer), offset, index) };
    }

    fn set_fragment_texture(&self, index: usize, texture: &Texture) {
        unsafe { self.0.setFragmentTexture_atIndex(Some(texture), index) };
    }

    fn set_vertex_bytes(&self, index: usize, bytes: &[u8]) {
        unsafe { self.0.setVertexBytes_length_atIndex(NonNull::from(bytes).cast(), bytes.len(), index) };
    }

    fn draw_triangles(&self, vertices: usize) {
        unsafe { self.0.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, vertices) };
    }

    fn draw_instances(&self, vertices: usize, first: usize, count: usize) {
        // The frame shader builds its vertices and instances from the draw stream.
        unsafe {
            self.0.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(MTLPrimitiveType::Triangle, 0, vertices, count, first)
        };
    }

    fn wait_fence(&self, fence: &Fence, stages: MTLRenderStages) {
        self.0.waitForFence_beforeStages(fence, stages);
    }

    fn update_fence(&self, fence: &Fence, stages: MTLRenderStages) {
        self.0.updateFence_afterStages(fence, stages);
    }

    fn finish(self) {
        self.0.endEncoding();
    }
}
