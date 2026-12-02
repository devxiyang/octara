//! Optional Vulkan compute, material, mesh, and profiling hooks.

mod compute;
mod draws;
mod profile;
mod registry;

pub(crate) use draws::{DrawCheckpoints, DrawRecord};
pub(crate) use profile::{Profiler, Stage};
pub(crate) use registry::{Registry, mesh_features};

use crate::{GpuContext, VulkanError, context::Device, memory::Buffer};
use ash::vk;
use octara_render::{
    GpuScene,
    abi::SceneRoot,
    extensions::{ComputePhase, GpuBufferHandle, GpuComputeExtension, GpuProfilerHook, SlabStats},
};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct WindowExtensions {
    compute: compute::Extensions,
    pub(crate) draws: DrawCheckpoints,
    uniforms: Option<Buffer>,
    parameters: Vec<[f32; 4]>,
    pub(crate) profiler: Option<Profiler>,
    slab: SlabStats,
}

impl WindowExtensions {
    pub(crate) fn update(&mut self, context: &GpuContext, scene: &GpuScene) -> Result<(), VulkanError> {
        self.draws.update(context, scene)?;
        if self.parameters != scene.extension_parameters {
            let parameters = if scene.extension_parameters.is_empty() {
                None
            } else {
                let mut buffer = Buffer::new(
                    &context.device,
                    size_of_val(scene.extension_parameters.as_slice()) as u64,
                    vk::BufferUsageFlags::STORAGE_BUFFER,
                    true,
                )?;
                buffer.write(&scene.extension_parameters);
                Some(buffer)
            };
            self.uniforms = parameters;
            self.parameters.clone_from(&scene.extension_parameters);
        }
        self.slab = SlabStats {
            segments: scene.segment_count() as u32,
            live_pages: scene.page_order().len() as u32,
            retired_pages: scene.retired_page_count() as u32,
        };
        Ok(())
    }

    pub(crate) fn parameter_address(&self) -> u64 {
        self.uniforms.as_ref().map_or(0, |buffer| buffer.address)
    }

    pub(crate) fn add_compute(&mut self, extension: Box<dyn GpuComputeExtension>) {
        self.compute.add(extension);
    }

    pub(crate) fn reset_dispatches(&mut self) -> Result<(), VulkanError> {
        self.compute.reset()
    }

    pub(crate) fn has_compute(&self, phase: ComputePhase) -> bool {
        self.compute.has_phase(phase)
    }

    pub(crate) fn run_compute(
        &mut self,
        context: &GpuContext,
        command: vk::CommandBuffer,
        root: &SceneRoot,
        address: u64,
        phase: ComputePhase,
    ) -> Result<(), VulkanError> {
        self.compute.run(context, command, root, address, phase)
    }

    pub(crate) fn create_buffer(&mut self, device: &Arc<Device>, bytes: &[u8]) -> Result<GpuBufferHandle, VulkanError> {
        self.compute.create_buffer(device, bytes)
    }

    pub(crate) fn buffer_bytes(&self, handle: GpuBufferHandle) -> Option<&[u8]> {
        self.compute.buffer_bytes(handle)
    }

    pub(crate) fn release_buffer(&mut self, handle: GpuBufferHandle) -> Result<(), VulkanError> {
        self.compute.release_buffer(handle)
    }

    pub(crate) fn set_profiler(&mut self, device: &Arc<Device>, hook: Option<Box<dyn GpuProfilerHook>>) -> Result<(), VulkanError> {
        self.profiler = hook.map(|hook| Profiler::new(device.clone(), hook)).transpose()?;
        Ok(())
    }

    pub(crate) fn slab(&self) -> SlabStats {
        self.slab
    }
}
