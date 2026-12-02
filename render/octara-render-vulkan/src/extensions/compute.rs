use crate::{GpuContext, VulkanError, context::Device, memory::Buffer};
use ash::vk;
use octara_render::{
    abi::{SceneRoot, SceneRootPush},
    extensions::{ComputeContext, ComputeDispatch, ComputePhase, GpuBufferHandle, GpuComputeExtension},
};
use std::sync::Arc;

use super::registry::BUFFER_LIMIT;

const POOL_SIZE: u32 = 32;

#[derive(Default)]
pub(super) struct Extensions {
    callbacks: Vec<Box<dyn GpuComputeExtension>>,
    buffers: Vec<Slot>,
    pools: DescriptorPools,
}

struct Slot {
    generation: u32,
    length: usize,
    buffer: Option<Buffer>,
}

#[derive(Default)]
struct DescriptorPools {
    items: Vec<Pool>,
    used: usize,
}

struct Pool {
    device: Arc<Device>,
    raw: vk::DescriptorPool,
}

impl Extensions {
    pub(super) fn add(&mut self, callback: Box<dyn GpuComputeExtension>) {
        self.callbacks.push(callback);
    }

    pub(super) fn has_phase(&self, phase: ComputePhase) -> bool {
        self.callbacks.iter().any(|callback| callback.phase() == phase)
    }

    pub(super) fn create_buffer(&mut self, device: &Arc<Device>, bytes: &[u8]) -> Result<GpuBufferHandle, VulkanError> {
        let mut buffer = Buffer::new(device, bytes.len() as u64, vk::BufferUsageFlags::STORAGE_BUFFER, true)?;
        buffer.write(bytes);
        if let Some((slot, storage)) = self.buffers.iter_mut().enumerate().find(|(_, item)| item.buffer.is_none()) {
            storage.buffer = Some(buffer);
            storage.length = bytes.len();
            return Ok(GpuBufferHandle { slot: slot as u32, generation: storage.generation });
        }
        let slot = u32::try_from(self.buffers.len()).map_err(|_| VulkanError::Invalid("the Vulkan GPU argument buffer table is full"))?;
        self.buffers.push(Slot { generation: 1, length: bytes.len(), buffer: Some(buffer) });
        Ok(GpuBufferHandle { slot, generation: 1 })
    }

    pub(super) fn buffer_bytes(&self, handle: GpuBufferHandle) -> Option<&[u8]> {
        let buffer = find_buffer(&self.buffers, handle)?;
        // The owning window verifies last-submission retirement before borrowing this slot.
        Some(unsafe { buffer.read::<u8>(self.buffers[handle.slot as usize].length) })
    }

    pub(super) fn release_buffer(&mut self, handle: GpuBufferHandle) -> Result<(), VulkanError> {
        find_buffer(&self.buffers, handle).ok_or(VulkanError::Invalid("the Vulkan GPU argument buffer handle has retired"))?;
        let slot = &mut self.buffers[handle.slot as usize];
        let generation = slot.generation.checked_add(1).ok_or(VulkanError::Invalid("Vulkan GPU buffer generation exhausted"))?;
        slot.buffer = None;
        slot.generation = generation;
        Ok(())
    }

    pub(super) fn reset(&mut self) -> Result<(), VulkanError> {
        if self.pools.used != 0 {
            for pool in &self.pools.items[..self.pools.used.div_ceil(POOL_SIZE as usize)] {
                // The previous frame retired before the current frame resets descriptor sets.
                unsafe { pool.device.raw.reset_descriptor_pool(pool.raw, vk::DescriptorPoolResetFlags::empty()) }?;
            }
            self.pools.used = 0;
        }
        Ok(())
    }

    pub(super) fn run(
        &mut self,
        context: &GpuContext,
        command: vk::CommandBuffer,
        root: &SceneRoot,
        address: u64,
        phase: ComputePhase,
    ) -> Result<(), VulkanError> {
        let mut target = Dispatch { context, command, address, buffers: &self.buffers, pools: &mut self.pools, error: None };
        for callback in self.callbacks.iter().filter(|callback| callback.phase() == phase) {
            callback.encode(root, &mut target);
            if let Some(error) = target.error.take() {
                return Err(error);
            }
        }
        Ok(())
    }
}

fn find_buffer(buffers: &[Slot], handle: GpuBufferHandle) -> Option<&Buffer> {
    buffers.get(handle.slot as usize).filter(|item| item.generation == handle.generation)?.buffer.as_ref()
}

impl DescriptorPools {
    fn allocate(&mut self, device: &Arc<Device>, layout: vk::DescriptorSetLayout) -> Result<vk::DescriptorSet, VulkanError> {
        let index = self.used / POOL_SIZE as usize;
        if self.items.len() <= index {
            let sizes = [vk::DescriptorPoolSize { ty: vk::DescriptorType::STORAGE_BUFFER, descriptor_count: POOL_SIZE * BUFFER_LIMIT }];
            // The pool reserves storage only for managed extension arguments.
            let raw = unsafe {
                device.raw.create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(POOL_SIZE).pool_sizes(&sizes), None)
            }?;
            self.items.push(Pool { device: device.clone(), raw });
        }
        let layouts = [layout];
        let info = vk::DescriptorSetAllocateInfo::default().descriptor_pool(self.items[index].raw).set_layouts(&layouts);
        // A frame owns this set until its containing command buffer retires.
        let set = unsafe { device.raw.allocate_descriptor_sets(&info) }?[0];
        self.used += 1;
        Ok(set)
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        // The window's Drop waits for its last submission.
        unsafe { self.device.raw.destroy_descriptor_pool(self.raw, None) }
    }
}

struct Dispatch<'a> {
    context: &'a GpuContext,
    command: vk::CommandBuffer,
    address: u64,
    buffers: &'a [Slot],
    pools: &'a mut DescriptorPools,
    error: Option<VulkanError>,
}

impl ComputeContext for Dispatch<'_> {
    fn dispatch(&mut self, dispatch: ComputeDispatch<'_>) {
        if self.error.is_none() {
            self.error = self.record(dispatch).err();
        }
    }
}

impl Dispatch<'_> {
    fn record(&mut self, dispatch: ComputeDispatch<'_>) -> Result<(), VulkanError> {
        let (pipeline, layout, descriptors) = self
            .context
            .extensions
            .compute_pipeline(dispatch.pipeline)
            .ok_or(VulkanError::Invalid("the Vulkan compute hook references an unregistered pipeline"))?;
        let d = &self.context.device;
        if dispatch.workgroups.contains(&0)
            || dispatch.workgroups.into_iter().zip(d.limits.max_compute_work_group_count).any(|(count, limit)| count > limit)
            || dispatch.threads_per_workgroup.contains(&0)
            || dispatch.buffers.len() > BUFFER_LIMIT as usize
        {
            return Err(VulkanError::Invalid("Vulkan extension dispatch exceeds the device's limits"));
        }
        let raw = &d.raw;
        let push = SceneRootPush { scene_root_ptr: self.address };
        // The command is recording. SPIR-V defines its native local workgroup size.
        unsafe {
            raw.cmd_bind_pipeline(self.command, vk::PipelineBindPoint::COMPUTE, pipeline);
            raw.cmd_push_constants(self.command, layout, vk::ShaderStageFlags::COMPUTE, 0, bytemuck::bytes_of(&push));
        }
        if !dispatch.buffers.is_empty() {
            let set = self.pools.allocate(d, descriptors)?;
            let mut infos = [vk::DescriptorBufferInfo::default(); BUFFER_LIMIT as usize];
            for (slot, &handle) in dispatch.buffers.iter().enumerate() {
                let buffer =
                    find_buffer(self.buffers, handle).ok_or(VulkanError::Invalid("the Vulkan GPU argument buffer handle has retired"))?;
                infos[slot] = vk::DescriptorBufferInfo::default().buffer(buffer.raw).range(buffer.size);
            }
            let mut writes = [vk::WriteDescriptorSet::default(); BUFFER_LIMIT as usize];
            let count = dispatch.buffers.len();
            for (index, (write, info)) in writes[..count].iter_mut().zip(&infos).enumerate() {
                *write = vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(index as u32)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(std::slice::from_ref(info));
            }
            // Each descriptor is immutable after recording until the containing frame retires.
            unsafe {
                raw.update_descriptor_sets(&writes[..count], &[]);
                raw.cmd_bind_descriptor_sets(self.command, vk::PipelineBindPoint::COMPUTE, layout, 0, &[set], &[]);
            }
        }
        let [x, y, z] = dispatch.workgroups;
        let memory = [vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)];
        // A later hook or frame stage can read the current dispatch's writes.
        unsafe {
            raw.cmd_dispatch(self.command, x, y, z);
            raw.cmd_pipeline_barrier2(self.command, &vk::DependencyInfo::default().memory_barriers(&memory));
        }
        Ok(())
    }
}
