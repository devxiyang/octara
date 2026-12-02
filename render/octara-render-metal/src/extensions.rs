//! Native extension lifetime, encoder hooks, and shared GPU buffers.

mod profile;
mod registry;

pub(crate) use profile::{Profiler, Stage as ProfileStage};
pub(crate) use registry::Registry;

use crate::{
    GpuContext, MetalError,
    residency::Residency,
    scene::write,
    target::{self, Buffer, Command, Encoder},
};
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use octara_render::{
    abi::{EXTENSION_MESH, EXTENSION_TILE, SceneRoot, SceneRootPush},
    extensions::{
        ComputeContext, ComputeDispatch, ComputePhase, GpuBufferHandle, GpuComputeExtension, GpuProfilerHook, MaterialId, MeshPipelineId,
        ResidencyStats, SlabStats,
    },
    pages::GpuScene,
};
use std::{ffi::c_void, ptr::NonNull};

#[derive(Default)]
pub(crate) struct WindowExtensions {
    compute: Vec<Box<dyn GpuComputeExtension>>,
    buffers: Vec<BufferSlot>,
    parameters: Option<Buffer>,
    uniforms: Vec<[f32; 4]>,
    pub(crate) profiler: Option<profile::Profiler>,
    slab: SlabStats,
}

struct BufferSlot {
    generation: u32,
    length: usize,
    buffer: Option<Buffer>,
}

impl WindowExtensions {
    pub(crate) fn add_compute(&mut self, extension: Box<dyn GpuComputeExtension>) {
        self.compute.push(extension);
    }

    pub(crate) fn create_buffer(
        &mut self,
        context: &GpuContext,
        residency: &mut Residency,
        bytes: &[u8],
    ) -> Result<GpuBufferHandle, MetalError> {
        let buffer = target::shared_buffer(context.device(), bytes.len())?;
        write(&buffer, 0, bytes);
        residency.add(ProtocolObject::from_ref(&*buffer));
        residency.commit();
        if let Some((slot, entry)) = self.buffers.iter_mut().enumerate().find(|(_, entry)| entry.buffer.is_none()) {
            entry.buffer = Some(buffer);
            entry.length = bytes.len();
            return Ok(GpuBufferHandle { slot: slot as u32, generation: entry.generation });
        }
        let slot = u32::try_from(self.buffers.len()).map_err(|_| "The Metal extension buffer registry is full")?;
        self.buffers.push(BufferSlot { generation: 1, length: bytes.len(), buffer: Some(buffer) });
        Ok(GpuBufferHandle { slot, generation: 1 })
    }

    fn buffer(&self, handle: GpuBufferHandle) -> Result<&Buffer, MetalError> {
        self.buffers
            .get(handle.slot as usize)
            .filter(|entry| entry.generation == handle.generation)
            .and_then(|entry| entry.buffer.as_ref())
            .ok_or_else(|| "The Metal extension buffer handle has retired".into())
    }

    pub(crate) fn buffer_bytes(&self, handle: GpuBufferHandle) -> Result<&[u8], MetalError> {
        let buffer = self.buffer(handle)?;
        // The owning window verifies that no submitted command can still write this storage.
        Ok(unsafe { std::slice::from_raw_parts(buffer.contents().cast::<u8>().as_ptr(), self.buffers[handle.slot as usize].length) })
    }

    pub(crate) fn remove_buffer(&mut self, residency: &mut Residency, handle: GpuBufferHandle) -> Result<(), MetalError> {
        self.buffer(handle)?;
        let entry = &mut self.buffers[handle.slot as usize];
        let generation = entry.generation.checked_add(1).ok_or("Metal extension buffer generation exhausted")?;
        let buffer = entry.buffer.take().expect("live extension buffer");
        entry.generation = generation;
        residency.remove(ProtocolObject::from_ref(&*buffer));
        residency.commit();
        Ok(())
    }

    pub(crate) fn update_scene(&mut self, context: &GpuContext, residency: &mut Residency, scene: &GpuScene) -> Result<(), MetalError> {
        if scene.extension_parameters != self.uniforms {
            if let Some(previous) = self.parameters.take() {
                residency.remove(ProtocolObject::from_ref(&*previous));
            }
            if !scene.extension_parameters.is_empty() {
                let buffer = target::shared_buffer(context.device(), size_of_val(scene.extension_parameters.as_slice()))?;
                write(&buffer, 0, &scene.extension_parameters);
                residency.add(ProtocolObject::from_ref(&*buffer));
                self.parameters = Some(buffer);
            }
            self.uniforms.clone_from(&scene.extension_parameters);
            residency.commit();
        }
        self.slab = SlabStats {
            segments: scene.segment_count() as u32,
            live_pages: scene.page_order().len() as u32,
            retired_pages: scene.retired_page_count() as u32,
        };
        Ok(())
    }

    pub(crate) fn parameters_address(&self) -> u64 {
        self.parameters.as_ref().map_or(0, |parameters| parameters.gpuAddress())
    }

    pub(crate) fn has_compute(&self, phase: ComputePhase) -> bool {
        self.compute.iter().any(|extension| extension.phase() == phase)
    }

    pub(crate) fn run_compute(
        &self,
        context: &GpuContext,
        encoder: &ProtocolObject<dyn MTLComputeCommandEncoder>,
        root: &Buffer,
        phase: ComputePhase,
    ) -> Result<(), MetalError> {
        if !self.has_compute(phase) {
            return Ok(());
        }
        // The host writes the entire shared root before command submission.
        let scene = unsafe { root.contents().cast::<SceneRoot>().as_ptr().read() };
        let mut target = DispatchContext { owner: self, context, encoder, root: root.gpuAddress(), error: None };
        for extension in self.compute.iter().filter(|extension| extension.phase() == phase) {
            extension.encode(&scene, &mut target);
            if let Some(error) = target.error.take() {
                return Err(error);
            }
        }
        Ok(())
    }

    pub(crate) fn set_profiler(&mut self, context: &GpuContext, hook: Option<Box<dyn GpuProfilerHook>>) -> Result<(), MetalError> {
        self.profiler = hook.map(|hook| profile::Profiler::new(context.device(), hook)).transpose()?;
        Ok(())
    }

    pub(crate) fn complete_profile(&mut self, frame: u64, residency: &Residency, context: &GpuContext) {
        if let Some(profiler) = &mut self.profiler {
            let stats = {
                let assets = context.assets.lock().expect("Metal assets");
                ResidencyStats {
                    window_bytes: residency.allocated_bytes(),
                    context_bytes: assets.allocated_bytes(),
                    texture_slots: assets.texture_slots(),
                }
            };
            profiler.complete(context.device(), frame, self.slab, stats);
        }
    }

    pub(crate) fn color_profile_pass(&self, descriptor: &MTLRenderPassDescriptor) {
        if let Some(profiler) = &self.profiler {
            profiler.render(descriptor);
        }
    }

    pub(crate) fn compute_encoder(
        &self,
        command: &Command,
        stage: ProfileStage,
    ) -> Option<objc2::rc::Retained<ProtocolObject<dyn MTLComputeCommandEncoder>>> {
        if let Some(profiler) = &self.profiler {
            let desc = MTLComputePassDescriptor::computePassDescriptor();
            profiler.compute(&desc, stage);
            command.computeCommandEncoderWithDescriptor(&desc)
        } else {
            command.computeCommandEncoder()
        }
    }

    pub(crate) fn render_checkpoint(
        &self,
        context: &GpuContext,
        pass: &Encoder,
        root: &Buffer,
        format: MTLPixelFormat,
        (primitive, pipeline_id, flags): (u32, u32, u32),
    ) -> Result<(), MetalError> {
        let push = SceneRootPush { scene_root_ptr: root.gpuAddress() };
        if flags & EXTENSION_MESH != 0 {
            let programs = context.extensions.meshes.lock().expect("Metal mesh registry");
            let mesh = programs.get(&MeshPipelineId(pipeline_id)).ok_or("The GPU scene references an unregistered Metal mesh")?;
            let state = registry::for_format(&mesh.render, format).ok_or("The Metal mesh does not support this window format")?;
            pass.setRenderPipelineState(state);
            pass.setDepthStencilState(Some(&context.alpha_depth));
            unsafe {
                pass.setMeshBytes_length_atIndex(bytes(&push), size_of::<SceneRootPush>(), 0);
                pass.setMeshBytes_length_atIndex(bytes(&primitive), size_of::<u32>(), 1);
                if mesh.has_object {
                    pass.setObjectBytes_length_atIndex(bytes(&push), size_of::<SceneRootPush>(), 0);
                    pass.setObjectBytes_length_atIndex(bytes(&primitive), size_of::<u32>(), 1);
                }
            }
            pass.drawMeshThreadgroups_threadsPerObjectThreadgroup_threadsPerMeshThreadgroup(
                size(mesh.dispatch.threadgroups),
                size(mesh.dispatch.object_threads),
                size(mesh.dispatch.mesh_threads),
            );
        } else if flags & EXTENSION_TILE != 0 {
            let programs = context.extensions.materials.lock().expect("Metal material registry");
            let material = programs.get(&MaterialId(pipeline_id)).ok_or("The GPU scene references an unregistered Metal material")?;
            let state = registry::for_format(&material.tile, format).ok_or("The Metal material did not register a tile function")?;
            pass.setRenderPipelineState(state);
            unsafe {
                pass.setTileBytes_length_atIndex(bytes(&push), size_of::<SceneRootPush>(), 0);
                pass.setTileBytes_length_atIndex(bytes(&primitive), size_of::<u32>(), 1);
            }
            pass.dispatchThreadsPerTile(MTLSize { width: pass.tileWidth(), height: pass.tileHeight(), depth: 1 });
        }
        Ok(())
    }
}

struct DispatchContext<'a> {
    owner: &'a WindowExtensions,
    context: &'a GpuContext,
    encoder: &'a ProtocolObject<dyn MTLComputeCommandEncoder>,
    root: u64,
    error: Option<MetalError>,
}

impl ComputeContext for DispatchContext<'_> {
    fn dispatch(&mut self, dispatch: ComputeDispatch<'_>) {
        if self.error.is_none() {
            self.error = self.try_dispatch(dispatch).err();
        }
    }
}

impl DispatchContext<'_> {
    fn try_dispatch(&self, dispatch: ComputeDispatch<'_>) -> Result<(), MetalError> {
        let programs = self.context.extensions.compute.lock().expect("Metal compute extension registry");
        let state = programs.get(&dispatch.pipeline).ok_or("The Metal compute hook referenced an unregistered pipeline")?;
        if dispatch.workgroups.contains(&0) || dispatch.threads_per_workgroup.contains(&0) {
            return Err("Metal extension dispatch dimensions must be positive".into());
        }
        let width = dispatch.threads_per_workgroup.into_iter().try_fold(1usize, |product, side| product.checked_mul(side as usize));
        if width.is_none_or(|width| width > state.maxTotalThreadsPerThreadgroup()) || dispatch.buffers.len() > 30 {
            return Err("Metal extension dispatch exceeds the pipeline's threadgroup or buffer limits".into());
        }
        self.encoder.setComputePipelineState(state);
        let push = SceneRootPush { scene_root_ptr: self.root };
        unsafe { self.encoder.setBytes_length_atIndex(bytes(&push), size_of::<SceneRootPush>(), 0) };
        for (index, &handle) in dispatch.buffers.iter().enumerate() {
            let buffer = self.owner.buffer(handle)?;
            unsafe { self.encoder.setBuffer_offset_atIndex(Some(buffer), 0, index + 1) };
        }
        self.encoder.dispatchThreadgroups_threadsPerThreadgroup(size(dispatch.workgroups), size(dispatch.threads_per_workgroup));
        self.encoder.memoryBarrierWithScope(MTLBarrierScope::Buffers | MTLBarrierScope::Textures);
        Ok(())
    }
}

fn size([width, height, depth]: [u32; 3]) -> MTLSize {
    MTLSize { width: width as usize, height: height as usize, depth: depth as usize }
}

fn bytes<T>(value: &T) -> NonNull<c_void> {
    NonNull::from_ref(value).cast()
}
