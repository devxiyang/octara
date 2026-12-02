use crate::{VulkanError, context::Device, pipelines::DEPTH_FORMAT};
use ash::vk::TaggedStructure;
use ash::{util, vk};
use std::{
    io::Cursor,
    sync::{Arc, Mutex},
};

pub(crate) const LINEAR_COLOR: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
pub(super) const PUSH_STAGES: vk::ShaderStageFlags =
    vk::ShaderStageFlags::from_raw(vk::ShaderStageFlags::COMPUTE.as_raw() | vk::ShaderStageFlags::ALL_GRAPHICS.as_raw());

pub(crate) struct BackdropPipelines {
    device: Arc<Device>,
    pub(super) range_set: vk::DescriptorSetLayout,
    pub(super) draw_set: vk::DescriptorSetLayout,
    pub(super) local_set: vk::DescriptorSetLayout,
    pub(super) range_layout: vk::PipelineLayout,
    pub(super) draw_layout: vk::PipelineLayout,
    pub(super) local_layout: vk::PipelineLayout,
    pub(super) range: vk::Pipeline,
    pub(super) effect: vk::Pipeline,
    pub(super) local_effect: vk::Pipeline,
    shades: [vk::ShaderModule; 4],
    resolve: Mutex<Vec<(vk::Format, vk::Pipeline)>>,
    pub(super) sampler: vk::Sampler,
}

impl BackdropPipelines {
    pub(crate) fn new(device: Arc<Device>) -> Result<Self, VulkanError> {
        let mut pipelines = Self {
            device,
            range_set: vk::DescriptorSetLayout::null(),
            draw_set: vk::DescriptorSetLayout::null(),
            local_set: vk::DescriptorSetLayout::null(),
            range_layout: vk::PipelineLayout::null(),
            draw_layout: vk::PipelineLayout::null(),
            local_layout: vk::PipelineLayout::null(),
            range: vk::Pipeline::null(),
            effect: vk::Pipeline::null(),
            local_effect: vk::Pipeline::null(),
            shades: [vk::ShaderModule::null(); 4],
            resolve: Mutex::default(),
            sampler: vk::Sampler::null(),
        };
        let raw = &pipelines.device.raw;
        let stage = vk::ShaderStageFlags::COMPUTE;
        let range = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(1)
            .stage_flags(stage)];
        let draw = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::VERTEX),
        ];
        // SAFETY: Each descriptor binding references an engine-owned input buffer or sampled target.
        unsafe {
            pipelines.range_set = raw.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&range), None)?;
            pipelines.draw_set = raw.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&draw), None)?;
            let push = [vk::PushConstantRange::default().size(8).stage_flags(PUSH_STAGES)];
            pipelines.range_layout = raw.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().set_layouts(&[pipelines.range_set]).push_constant_ranges(&push),
                None,
            )?;
            pipelines.draw_layout = raw.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().set_layouts(&[pipelines.draw_set]).push_constant_ranges(&push),
                None,
            )?;
            if pipelines.device.local_read {
                let local = [draw[0].descriptor_type(vk::DescriptorType::INPUT_ATTACHMENT), draw[1]];
                pipelines.local_set =
                    raw.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&local), None)?;
                pipelines.local_layout = raw.create_pipeline_layout(
                    &vk::PipelineLayoutCreateInfo::default().set_layouts(&[pipelines.local_set]).push_constant_ranges(&push),
                    None,
                )?;
            }
            let sampler = vk::SamplerCreateInfo::default()
                .mag_filter(vk::Filter::LINEAR)
                .min_filter(vk::Filter::LINEAR)
                .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE);
            pipelines.sampler = raw.create_sampler(&sampler, None)?;
            let shader_count = if pipelines.device.local_read { 4 } else { 3 };
            for (shader, bytes) in pipelines.shades[..shader_count].iter_mut().zip(SPIRV) {
                let data = util::read_spv(&mut Cursor::new(bytes)).map_err(|_| VulkanError::Invalid("invalid Vulkan backdrop module"))?;
                *shader = raw.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&data), None)?;
            }
            let compute = [vk::ComputePipelineCreateInfo::default()
                .layout(pipelines.range_layout)
                .stage(vk::PipelineShaderStageCreateInfo::default().stage(stage).module(pipelines.shades[0]).name(c"main"))];
            pipelines.range = created(raw, raw.create_compute_pipelines(vk::PipelineCache::null(), &compute, None))?;
        }
        pipelines.effect = pipelines.graphics(LINEAR_COLOR, false, false)?;
        if pipelines.device.local_read {
            pipelines.local_effect = pipelines.graphics(LINEAR_COLOR, false, true)?;
        }
        Ok(pipelines)
    }

    pub(crate) fn resolve(&self, format: vk::Format) -> Result<vk::Pipeline, VulkanError> {
        let mut cache = self.resolve.lock().unwrap();
        if let Some((_, pipeline)) = cache.iter().find(|(existing, _)| *existing == format) {
            return Ok(*pipeline);
        }
        let pipeline = self.graphics(format, true, false)?;
        cache.push((format, pipeline));
        Ok(pipeline)
    }

    fn graphics(&self, format: vk::Format, resolve: bool, local: bool) -> Result<vk::Pipeline, VulkanError> {
        let map = [vk::SpecializationMapEntry::default().constant_id(0).offset(0).size(4)];
        let bytes = u32::from(resolve).to_ne_bytes();
        let specialize = vk::SpecializationInfo::default().map_entries(&map).data(&bytes);
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(self.shades[1])
                .name(c"main")
                .specialization_info(&specialize),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(self.shades[if local { 3 } else { 2 }])
                .name(c"main")
                .specialization_info(&specialize),
        ];
        let vertex = vk::PipelineVertexInputStateCreateInfo::default();
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default().polygon_mode(vk::PolygonMode::FILL).line_width(1.0);
        let samples = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let colors = [vk::PipelineColorBlendAttachmentState::default().color_write_mask(vk::ColorComponentFlags::RGBA)];
        let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&colors);
        let states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&states);
        let formats = [format];
        let mut rendering = vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&formats);
        if local {
            rendering = rendering.depth_attachment_format(DEPTH_FORMAT);
        }
        let depth = vk::PipelineDepthStencilStateCreateInfo::default();
        let mut info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&samples)
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(if local { self.local_layout } else { self.draw_layout })
            .push(&mut rendering);
        if local {
            info = info.depth_stencil_state(&depth);
        }
        let raw = &self.device.raw;
        // SAFETY: The declared attachment formats match the corresponding dynamic rendering pass.
        created(raw, unsafe { raw.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None) })
    }
}

fn created(raw: &ash::Device, result: Result<Vec<vk::Pipeline>, (Vec<vk::Pipeline>, vk::Result)>) -> Result<vk::Pipeline, VulkanError> {
    match result {
        Ok(handles) => Ok(handles[0]),
        Err((handles, error)) => {
            for pipeline in handles {
                // SAFETY: Vulkan transfers ownership of partially created pipelines even on failure.
                unsafe { raw.destroy_pipeline(pipeline, None) };
            }
            Err(error.into())
        }
    }
}

impl Drop for BackdropPipelines {
    fn drop(&mut self) {
        // SAFETY: The context shuts down its queue before dropping shared pipelines.
        unsafe {
            let raw = &self.device.raw;
            for (_, pipeline) in self.resolve.get_mut().unwrap() {
                raw.destroy_pipeline(*pipeline, None);
            }
            raw.destroy_pipeline(self.range, None);
            raw.destroy_pipeline(self.effect, None);
            raw.destroy_pipeline(self.local_effect, None);
            raw.destroy_pipeline_layout(self.range_layout, None);
            raw.destroy_pipeline_layout(self.draw_layout, None);
            raw.destroy_pipeline_layout(self.local_layout, None);
            raw.destroy_descriptor_set_layout(self.range_set, None);
            raw.destroy_descriptor_set_layout(self.draw_set, None);
            raw.destroy_descriptor_set_layout(self.local_set, None);
            raw.destroy_sampler(self.sampler, None);
            for shader in self.shades {
                raw.destroy_shader_module(shader, None);
            }
        }
    }
}

const SPIRV: [&[u8]; 4] = [
    include_bytes!(concat!(env!("OUT_DIR"), "/backdrop_ranges.comp.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/backdrop.vert.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/backdrop.frag.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/backdrop_local.frag.spv")),
];
