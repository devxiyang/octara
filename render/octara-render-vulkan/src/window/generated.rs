//! Generated execution of the same cull-produced draw records used by indirect rendering.

use crate::{VulkanError, context::Device, memory::Buffer};
use ash::vk::{self, TaggedStructure};
use std::{ptr, sync::Arc};

const STAGES: vk::ShaderStageFlags =
    vk::ShaderStageFlags::from_raw(vk::ShaderStageFlags::VERTEX.as_raw() | vk::ShaderStageFlags::FRAGMENT.as_raw());
const RECORD_BYTES: u64 = size_of::<vk::DrawIndirectCommand>() as u64;

pub(super) struct GeneratedDraws {
    device: Arc<Device>,
    layout: vk::IndirectCommandsLayoutEXT,
    pipelines: [vk::Pipeline; 3],
    scratch: [Option<Preprocess>; 3],
}
struct Preprocess {
    _buffer: Buffer,
    address: u64,
    size: u64,
}

impl GeneratedDraws {
    pub(super) fn new(device: Arc<Device>, pipelines: [vk::Pipeline; 3]) -> Result<Self, VulkanError> {
        let token = [vk::IndirectCommandsLayoutTokenEXT::default().ty(vk::IndirectCommandsTokenTypeEXT::DRAW).offset(0)];
        let create =
            vk::IndirectCommandsLayoutCreateInfoEXT::default().shader_stages(STAGES).indirect_stride(RECORD_BYTES as u32).tokens(&token);
        let generated = device.generated_commands.as_ref().expect("enabled generated commands");
        let mut layout = vk::IndirectCommandsLayoutEXT::null();
        // SAFETY: The layout's single DRAW token describes one native indirect record and needs no pipeline layout.
        let result =
            unsafe { (generated.fp().create_indirect_commands_layout_ext)(device.raw.handle(), &create, ptr::null(), &mut layout) };
        if result != vk::Result::SUCCESS {
            return Err(result.into());
        }

        let mut result = Self { device, layout, pipelines, scratch: std::array::from_fn(|_| None) };
        for (index, pipeline) in pipelines.into_iter().enumerate() {
            result.scratch[index] = result.allocate_preprocess(pipeline)?;
        }
        Ok(result)
    }

    fn allocate_preprocess(&self, pipeline: vk::Pipeline) -> Result<Option<Preprocess>, VulkanError> {
        let mut pipeline = vk::GeneratedCommandsPipelineInfoEXT::default().pipeline(pipeline);
        let request = vk::GeneratedCommandsMemoryRequirementsInfoEXT::default()
            .indirect_commands_layout(self.layout)
            .max_sequence_count(1)
            .push(&mut pipeline);
        let mut requirements = vk::MemoryRequirements2::default();
        let generated = self.device.generated_commands.as_ref().expect("enabled generated commands");
        // SAFETY: The pipeline and token layout belong to this device and use the same graphics stages.
        unsafe { (generated.fp().get_generated_commands_memory_requirements_ext)(self.device.raw.handle(), &request, &mut requirements) };
        let request = requirements.memory_requirements;
        if request.size == 0 {
            return Ok(None);
        }
        let alignment = request.alignment.max(1);
        let size = request.size.checked_add(alignment - 1).ok_or(VulkanError::Invalid("generated draw scratch size overflowed"))?;
        let buffer = Buffer::preprocess(&self.device, size, request.memory_type_bits)?;
        Ok(Some(Preprocess { address: buffer.address.next_multiple_of(alignment), size: request.size, _buffer: buffer }))
    }

    pub(super) fn matches(&self, pipelines: [vk::Pipeline; 3]) -> bool {
        self.pipelines == pipelines
    }

    pub(super) fn record(&self, command: vk::CommandBuffer, mode: usize, indirect: &Buffer, offset: u64) {
        let mut pipeline = vk::GeneratedCommandsPipelineInfoEXT::default().pipeline(self.pipelines[mode]);
        let (preprocess_address, preprocess_size) = self.scratch[mode].as_ref().map_or((0, 0), |scratch| (scratch.address, scratch.size));
        let execution = vk::GeneratedCommandsInfoEXT::default()
            .shader_stages(STAGES)
            .indirect_commands_layout(self.layout)
            .indirect_address(indirect.address + offset)
            .indirect_address_size(RECORD_BYTES)
            .preprocess_address(preprocess_address)
            .preprocess_size(preprocess_size)
            .max_sequence_count(1)
            .sequence_count_address(indirect.address + offset + RECORD_BYTES)
            .push(&mut pipeline);
        let generated = self.device.generated_commands.as_ref().expect("enabled generated commands");
        // SAFETY: The draw loop has bound the matching graphics pipeline and resources. This frame owns
        // independent preprocess storage per mode, including through timeline completion.
        unsafe { (generated.fp().cmd_execute_generated_commands_ext)(command, vk::FALSE, &execution) };
    }
}

impl Drop for GeneratedDraws {
    fn drop(&mut self) {
        let generated = self.device.generated_commands.as_ref().expect("enabled generated commands");
        // SAFETY: The window retires its previous submission before replacing or dropping the generated draws.
        unsafe { (generated.fp().destroy_indirect_commands_layout_ext)(self.device.raw.handle(), self.layout, ptr::null()) };
    }
}
