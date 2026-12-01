//! AOT fullscreen pipeline and reusable descriptor sets for a blur pyramid.

use crate::{Device, Texture, pipeline::Pipelines, vk};
use std::{io::Cursor, sync::Arc};

pub(super) const FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;

pub(super) struct Program {
    device: Arc<Device>,
    pub(super) pipeline: vk::Pipeline,
    pub(super) layout: vk::PipelineLayout,
    pub(super) set: vk::DescriptorSetLayout,
    sampler: vk::Sampler,
}

impl Program {
    pub(super) fn new(device: &Arc<Device>, pipelines: &Pipelines, push_size: u32) -> Result<Self, String> {
        let raw = device.raw();
        let mut program = Self {
            device: device.clone(),
            pipeline: vk::Pipeline::null(),
            layout: vk::PipelineLayout::null(),
            set: vk::DescriptorSetLayout::null(),
            sampler: vk::Sampler::null(),
        };
        let bindings = [vk::DescriptorSetLayoutBinding::default()
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
        let sets = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
        let pushes = [vk::PushConstantRange { size: push_size, stage_flags: vk::ShaderStageFlags::FRAGMENT, offset: 0 }];
        let sampler = vk::SamplerCreateInfo::default()
            .min_filter(vk::Filter::LINEAR)
            .mag_filter(vk::Filter::LINEAR)
            .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE);
        // SAFETY: The bindings, sampler and push range describe the AOT fragment shader.
        unsafe {
            program.set = device.check("create blur descriptor layout", raw.create_descriptor_set_layout(&sets, None))?;
            let layouts = [program.set];
            let layout = vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts).push_constant_ranges(&pushes);
            program.layout = device.check("create blur pipeline layout", raw.create_pipeline_layout(&layout, None))?;
            program.sampler = device.check("create blur sampler", raw.create_sampler(&sampler, None))?;
        }
        let vertex = include_bytes!("../shaders/kawase.vert.spv");
        let fragment = ash::util::read_spv(&mut Cursor::new(include_bytes!("../shaders/kawase.frag.spv")))
            .map_err(|error| format!("Invalid SPIR-V blur shader: {error}"))?;
        program.pipeline =
            device.check("create blur pipeline", pipelines.fullscreen(program.layout, FORMAT, (c"main", vertex), (c"main", &fragment)))?;
        Ok(program)
    }

    pub(super) fn update(&self, set: vk::DescriptorSet, source: &Texture) {
        let images = [vk::DescriptorImageInfo::default()
            .image_view(source.view())
            .sampler(self.sampler)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let writes = [vk::WriteDescriptorSet::default()
            .dst_set(set)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .image_info(&images)];
        // SAFETY: The upload ring waited for this slot before reusing any set.
        unsafe { self.device.raw().update_descriptor_sets(&writes, &[]) };
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        // SAFETY: The frame retains the program while it uses any part of it.
        unsafe {
            self.device.raw().destroy_pipeline(self.pipeline, None);
            self.device.raw().destroy_pipeline_layout(self.layout, None);
            self.device.raw().destroy_descriptor_set_layout(self.set, None);
            self.device.raw().destroy_sampler(self.sampler, None);
        }
    }
}
