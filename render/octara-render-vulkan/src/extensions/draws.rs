use crate::{GpuContext, VulkanError, context::Device, memory::Buffer};
use ash::{util, vk};
use bytemuck::{Pod, Zeroable};
use octara_render::{
    GpuScene,
    abi::{BackdropPayload, EXTENSION_MESH, EXTENSION_TILE, ExtensionPayload, PRIMS_PER_PAGE, PrimKind, SceneRootPush, unpack_half2},
    extensions::MeshPipelineId,
};
use std::{io::Cursor, sync::Arc};

use super::registry::pipeline_result;

#[derive(Clone, Copy, Debug, Pod, Zeroable)]
#[repr(C)]
pub(crate) struct DrawRecord {
    pub(crate) reference: u32,
    pub(crate) pipeline_id: u32,
    pub(crate) flags: u32,
    pub(crate) kind: u32,
    groups: [u32; 4],
    alpha: [u32; 4],
    draw: [u32; 4],
    counts: [u32; 4],
}

impl DrawRecord {
    pub(crate) fn is_local_backdrop(&self) -> bool {
        self.kind == PrimKind::BackdropEffect as u32 && self.groups[2] != 0
    }

    fn update_backdrop(&mut self, scene: &GpuScene) {
        let chromatic = self.groups[1]
            .checked_sub(1)
            .and_then(|index| scene.backdrop_parameters.get(index as usize))
            .map_or(0.0, |parameters| parameters.chromatic);
        self.groups[2] = u32::from(unpack_half2(self.groups[0])[0] <= 0.0 && chromatic == 0.0);
    }
}

#[derive(Default)]
pub(crate) struct DrawCheckpoints {
    revision: Option<(u64, u64, u64)>,
    pub(crate) records: Vec<DrawRecord>,
    program: Option<RangeProgram>,
    buffer: Option<Buffer>,
    states: Vec<vk::Pipeline>,
    pipeline_format: Option<vk::Format>,
    highest_parameter: u64,
    highest_backdrop_parameter: u32,
}

struct RangeProgram {
    device: Arc<Device>,
    shader: vk::ShaderModule,
    descriptors: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
}

impl DrawCheckpoints {
    pub(crate) fn update(&mut self, context: &GpuContext, scene: &GpuScene) -> Result<(), VulkanError> {
        let revision = (scene.id(), scene.page_geometry_revision(), scene.order_revision());
        if self.revision == Some(revision) {
            if context.device.local_read {
                for record in &mut self.records {
                    if record.kind == PrimKind::BackdropEffect as u32 {
                        record.update_backdrop(scene);
                    }
                }
            }
            return self.validate_parameters(scene);
        }

        self.records.clear();
        self.pipeline_format = None;
        self.highest_parameter = 0;
        self.highest_backdrop_parameter = 0;
        for &id in scene.page_order() {
            let desc = scene.page_descs()[id.index() as usize];
            let segment =
                scene.segment(desc.segment_index()).ok_or(VulkanError::Invalid("an extension page refers to an unknown segment"))?;
            let headers = desc.page_in_segment as usize * PRIMS_PER_PAGE;
            let payloads = desc.payload_page_slot as usize * PRIMS_PER_PAGE;
            for slot in 0..desc.primitive_count() {
                let header = segment.headers()[headers + slot];
                let kind = header.kind();
                if !matches!(kind, Some(PrimKind::CustomMaterialOrMesh | PrimKind::BackdropEffect)) {
                    continue;
                }
                let payload = segment.payloads()[payloads + header.payload_slot as usize];
                let extension = ExtensionPayload::from(payload);
                if kind == Some(PrimKind::CustomMaterialOrMesh) {
                    self.highest_parameter = self.highest_parameter.max(extension.parameters_ptr);
                }
                if kind == Some(PrimKind::CustomMaterialOrMesh) && extension.flags & EXTENSION_TILE != 0 {
                    return Err(VulkanError::Invalid("Vulkan materials use a fragment pipeline"));
                }
                let mut record = DrawRecord::zeroed();
                record.reference = id.index() * PRIMS_PER_PAGE as u32 + slot as u32;
                record.pipeline_id = extension.pipeline_id;
                record.flags = if kind == Some(PrimKind::CustomMaterialOrMesh) { extension.flags } else { 0 };
                record.kind = header.kind_and_flags & 15;
                if kind == Some(PrimKind::CustomMaterialOrMesh) && extension.flags & EXTENSION_MESH != 0 {
                    let [x, y, z] = context.extensions.mesh_shape(MeshPipelineId(extension.pipeline_id))?.threadgroups;
                    record.groups = [x, y, z, 0];
                }
                if kind == Some(PrimKind::BackdropEffect) {
                    let backdrop = BackdropPayload::from(payload);
                    self.highest_backdrop_parameter = self.highest_backdrop_parameter.max(backdrop.flags);
                    record.groups = [backdrop.radius, backdrop.flags, 0, 0];
                    if context.device.local_read {
                        record.update_backdrop(scene);
                    }
                }
                self.records.push(record);
            }
        }
        if !self.records.is_empty() {
            if self.program.is_none() {
                self.program = Some(RangeProgram::new(context.device.clone())?);
            }
            let program = self.program.as_ref().expect("Vulkan extension ranges program");
            let size = 16 + (self.records.len() + 1) * size_of::<DrawRecord>();
            if self.buffer.as_ref().is_none_or(|buffer| buffer.size < size as u64) {
                let buffer = Buffer::new(
                    &context.device,
                    size.next_power_of_two() as u64,
                    vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::INDIRECT_BUFFER,
                    true,
                )?;
                program.bind(&buffer);
                self.buffer = Some(buffer);
            }
            let buffer = self.buffer.as_mut().expect("Vulkan extension ranges buffer");
            buffer.write(&[self.records.len() as u32, 0u32, 0, 0]);
            buffer.write_at(16, &self.records);
        }
        self.validate_parameters(scene)?;
        self.revision = Some(revision);
        Ok(())
    }

    fn validate_parameters(&self, scene: &GpuScene) -> Result<(), VulkanError> {
        if self.highest_parameter > scene.extension_parameters.len() as u64 {
            return Err(VulkanError::Invalid("a Vulkan GPU extension references missing parameters"));
        }
        if self.highest_backdrop_parameter as usize > scene.backdrop_parameters.len() {
            return Err(VulkanError::Invalid("a Vulkan backdrop references missing optical parameters"));
        }
        Ok(())
    }

    pub(crate) fn prepare_pipelines(&mut self, context: &GpuContext, format: vk::Format) -> Result<(), VulkanError> {
        if self.records.is_empty() || self.pipeline_format == Some(format) {
            return Ok(());
        }
        self.states.clear();
        for record in &self.records {
            let state = if record.kind == PrimKind::BackdropEffect as u32 {
                vk::Pipeline::null()
            } else {
                context.extensions.graphics_pipeline(context, format, record.flags & EXTENSION_MESH != 0, record.pipeline_id)?
            };
            self.states.push(state);
        }
        self.pipeline_format = Some(format);
        Ok(())
    }

    pub(crate) fn prepare_gpu(&self, context: &GpuContext, command: vk::CommandBuffer, root: &SceneRootPush) {
        if self.records.is_empty() {
            return;
        }
        let program = self.program.as_ref().expect("Vulkan extension ranges program");
        let raw = &context.device.raw;
        // Compute writes the alpha and extension indirect arguments for this frame.
        unsafe {
            raw.cmd_bind_pipeline(command, vk::PipelineBindPoint::COMPUTE, program.pipeline);
            raw.cmd_bind_descriptor_sets(command, vk::PipelineBindPoint::COMPUTE, program.layout, 0, &[program.set], &[]);
            raw.cmd_push_constants(command, program.layout, vk::ShaderStageFlags::COMPUTE, 0, bytemuck::bytes_of(root));
            raw.cmd_dispatch(command, (self.records.len() as u32 + 1).div_ceil(64), 1, 1);
        }
    }

    pub(crate) fn draw_alpha(&self, device: &ash::Device, command: vk::CommandBuffer, alpha: vk::Pipeline, index: usize) {
        let buffer = self.buffer.as_ref().expect("Vulkan extension ranges buffer");
        let offset = record_offset(index) + std::mem::offset_of!(DrawRecord, alpha) as u64;
        // The indirect command has been generated by the extension range pass.
        unsafe {
            device.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, alpha);
            let count = record_offset(index) + std::mem::offset_of!(DrawRecord, counts) as u64;
            device.cmd_draw_indirect_count(command, buffer.raw, offset, buffer.raw, count, 1, 16);
        }
    }

    pub(crate) fn draw_extension(&self, context: &GpuContext, command: vk::CommandBuffer, index: usize) {
        let buffer = self.buffer.as_ref().expect("Vulkan extension ranges buffer");
        let record = &self.records[index];
        let offset = record_offset(index) + std::mem::offset_of!(DrawRecord, draw) as u64;
        let device = &context.device.raw;
        // The registered pipeline is resident in this context and shares its rendering attachments.
        unsafe {
            device.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, self.states[index]);
            if record.flags & EXTENSION_MESH != 0 {
                context
                    .device
                    .mesh_shader
                    .as_ref()
                    .expect("registered Vulkan mesh")
                    .cmd_draw_mesh_tasks_indirect(command, buffer.raw, offset, 1, 12);
            } else {
                let count = record_offset(index) + std::mem::offset_of!(DrawRecord, counts) as u64 + 4;
                device.cmd_draw_indirect_count(command, buffer.raw, offset, buffer.raw, count, 1, 16);
            }
        }
    }
}

fn record_offset(index: usize) -> u64 {
    (16 + index * size_of::<DrawRecord>()) as u64
}

impl RangeProgram {
    fn new(device: Arc<Device>) -> Result<Self, VulkanError> {
        let mut program = Self {
            device,
            shader: vk::ShaderModule::null(),
            descriptors: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
            pool: vk::DescriptorPool::null(),
            set: vk::DescriptorSet::null(),
        };
        let raw = &program.device.raw;
        let code = util::read_spv(&mut Cursor::new(include_bytes!(concat!(env!("OUT_DIR"), "/extension_ranges.comp.spv"))))
            .map_err(|_| VulkanError::Invalid("invalid Vulkan extension range shader"))?;
        let binding = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_count(1)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .stage_flags(vk::ShaderStageFlags::COMPUTE)];
        // The embedded compute module was built against the generated scene ABI.
        unsafe {
            program.shader = raw.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)?;
            program.descriptors =
                raw.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&binding), None)?;
            let layouts = [program.descriptors];
            let push = [vk::PushConstantRange::default().size(8).stage_flags(vk::ShaderStageFlags::COMPUTE)];
            program.layout = raw
                .create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts).push_constant_ranges(&push), None)?;
            let stage =
                vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::COMPUTE).module(program.shader).name(c"main");
            let create = vk::ComputePipelineCreateInfo::default().layout(program.layout).stage(stage);
            program.pipeline = pipeline_result(&program.device, raw.create_compute_pipelines(vk::PipelineCache::null(), &[create], None))?;
            let size = [vk::DescriptorPoolSize { ty: vk::DescriptorType::STORAGE_BUFFER, descriptor_count: 1 }];
            program.pool = raw.create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&size), None)?;
            program.set = raw
                .allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(program.pool).set_layouts(&layouts))?
                [0];
        }
        Ok(program)
    }

    fn bind(&self, buffer: &Buffer) {
        let info = [vk::DescriptorBufferInfo::default().buffer(buffer.raw).range(buffer.size)];
        let writes = [vk::WriteDescriptorSet::default()
            .dst_set(self.set)
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&info)];
        // Rebinding occurs only after the window's last timeline value has completed.
        unsafe { self.device.raw.update_descriptor_sets(&writes, &[]) };
    }
}

impl Drop for RangeProgram {
    fn drop(&mut self) {
        // The window waits for submission retirement before dropping this program.
        unsafe {
            self.device.raw.destroy_descriptor_pool(self.pool, None);
            self.device.raw.destroy_pipeline(self.pipeline, None);
            self.device.raw.destroy_pipeline_layout(self.layout, None);
            self.device.raw.destroy_descriptor_set_layout(self.descriptors, None);
            self.device.raw.destroy_shader_module(self.shader, None);
        }
    }
}
