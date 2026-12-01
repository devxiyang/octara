//! One full Vulkan subgroup per damage bin.

use super::*;
use crate::ring::BufferSlice;
use octara_render::plan::{CompactionMask, bytemuck};

const ADDRESS_BYTES: usize = 3 * size_of::<vk::DeviceAddress>();
const PUSH_BYTES: usize = ADDRESS_BYTES + size_of::<CompactionMask>();
const _: () = assert!(ADDRESS_BYTES == 24 && PUSH_BYTES == 64);

pub(crate) struct Compaction {
    device: Arc<Device>,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    width: u32,
}

impl Compaction {
    pub(crate) fn new(device: &Arc<Device>) -> Option<Self> {
        let width = device.capabilities().compute_subgroup_width;
        if width == 0 {
            return None;
        }
        let raw = device.raw();
        let module = Shader::new(raw, Code::Bytes(include_bytes!("../shaders/compaction.comp.spv"))).ok()?;
        let range = [vk::PushConstantRange::default().stage_flags(vk::ShaderStageFlags::COMPUTE).size(PUSH_BYTES as u32)];
        // SAFETY: A 64-byte compute push range fits the mandatory Vulkan limit.
        let layout =
            unsafe { raw.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&range), None) }.ok()?;
        let map = [vk::SpecializationMapEntry { constant_id: 0, offset: 0, size: size_of::<u32>() }];
        let bytes = width.to_ne_bytes();
        let specialize = vk::SpecializationInfo::default().map_entries(&map).data(&bytes);
        let stage = vk::PipelineShaderStageCreateInfo::default()
            .flags(vk::PipelineShaderStageCreateFlags::REQUIRE_FULL_SUBGROUPS)
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(module.module)
            .name(c"main")
            .specialization_info(&specialize);
        let info = vk::ComputePipelineCreateInfo::default().stage(stage).layout(layout);
        // SAFETY: A full subgroup was enabled during device creation. The specialization matches the physical width.
        let pipeline = match unsafe { raw.create_compute_pipelines(vk::PipelineCache::null(), &[info], None) } {
            Ok(pipelines) => pipelines[0],
            Err((pipelines, _)) => {
                // SAFETY: No commands have been recorded, so any partial state can be destroyed now.
                unsafe {
                    for pipeline in pipelines.into_iter().filter(|&pipeline| pipeline != vk::Pipeline::null()) {
                        raw.destroy_pipeline(pipeline, None);
                    }
                    raw.destroy_pipeline_layout(layout, None);
                }
                return None;
            }
        };
        Some(Self { device: device.clone(), layout, pipeline, width })
    }

    pub(crate) fn bind(&self, command: vk::CommandBuffer) {
        // SAFETY: The primary command is recording outside dynamic rendering and uses this device.
        unsafe { self.device.raw().cmd_bind_pipeline(command, vk::PipelineBindPoint::COMPUTE, self.pipeline) };
    }

    pub(crate) fn record(
        &self,
        command: vk::CommandBuffer,
        source: BufferSlice,
        target: BufferSlice,
        indirect: BufferSlice,
        mask: CompactionMask,
    ) {
        let mut push = [0; PUSH_BYTES];
        push[..ADDRESS_BYTES].copy_from_slice(bytemuck::bytes_of(&[source.address, target.address, indirect.address]));
        push[ADDRESS_BYTES..].copy_from_slice(bytemuck::bytes_of(&mask));
        // SAFETY: The three addresses designate live aligned frame allocations covering their respective bindings.
        unsafe {
            let raw = self.device.raw();
            raw.cmd_push_constants(command, self.layout, vk::ShaderStageFlags::COMPUTE, 0, &push);
            raw.cmd_dispatch(command, mask.count.div_ceil(self.width), 1, 1);
        }
    }
}

impl Drop for Compaction {
    fn drop(&mut self) {
        // SAFETY: The frame ring drains all submitted frames before its encoder and its pipelines are dropped.
        unsafe {
            self.device.raw().destroy_pipeline(self.pipeline, None);
            self.device.raw().destroy_pipeline_layout(self.layout, None);
        }
    }
}
