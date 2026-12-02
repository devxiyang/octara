use crate::{VulkanError, context::Device};
use ash::{util, vk};
use std::{
    collections::HashMap,
    io::Cursor,
    sync::{Arc, Mutex},
};

pub(crate) const DEPTH_FORMAT: vk::Format = vk::Format::D16_UNORM;

pub(crate) struct Pipelines {
    device: Arc<Device>,
    pub(crate) textures: vk::DescriptorSetLayout,
    pub(crate) texture_limit: u32,
    pub(crate) layout: vk::PipelineLayout,
    pub(crate) stages: vk::Pipeline,
    pub(crate) cull: vk::Pipeline,
    pub(crate) prefix: vk::Pipeline,
    shader_modules: [vk::ShaderModule; 5],
    draws: Mutex<HashMap<vk::Format, [vk::Pipeline; 3]>>,
}

impl Pipelines {
    pub(crate) fn new(device: Arc<Device>) -> Result<Self, VulkanError> {
        let limits = &device.limits;
        let texture_limit = limits
            .max_per_stage_descriptor_sampled_images
            .min(limits.max_descriptor_set_sampled_images)
            .min(limits.max_per_stage_resources.saturating_sub(1))
            .min(16_384);
        let mut result = Self {
            device,
            textures: vk::DescriptorSetLayout::null(),
            texture_limit,
            layout: vk::PipelineLayout::null(),
            stages: vk::Pipeline::null(),
            cull: vk::Pipeline::null(),
            prefix: vk::Pipeline::null(),
            shader_modules: [vk::ShaderModule::null(); 5],
            draws: Mutex::default(),
        };

        let stage = vk::ShaderStageFlags::FRAGMENT;
        let bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(texture_limit)
                .stage_flags(stage),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .descriptor_count(1)
                .stage_flags(stage),
        ];
        let flags = [vk::DescriptorBindingFlags::PARTIALLY_BOUND, vk::DescriptorBindingFlags::empty()];
        let mut binding_flags = vk::DescriptorSetLayoutBindingFlagsCreateInfo::default().binding_flags(&flags);
        let descriptor = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings).push_next(&mut binding_flags);
        let raw = &result.device.raw;
        // SAFETY: The chosen features and descriptor counts fit this device.
        result.textures = unsafe { raw.create_descriptor_set_layout(&descriptor, None) }?;
        let layouts = [result.textures];
        let push =
            [vk::PushConstantRange::default().size(8).stage_flags(vk::ShaderStageFlags::COMPUTE | vk::ShaderStageFlags::ALL_GRAPHICS)];
        let layout = vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts).push_constant_ranges(&push);
        // SAFETY: The texture layout is live and the root address is one eight-byte value.
        result.layout = unsafe { raw.create_pipeline_layout(&layout, None) }?;
        for (slot, bytes) in result.shader_modules.iter_mut().zip(SPIRV) {
            let words = util::read_spv(&mut Cursor::new(bytes)).map_err(|_| VulkanError::Invalid("invalid Octara SPIR-V module"))?;
            // SAFETY: glslang built these modules for Vulkan 1.3.
            *slot = unsafe { raw.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None) }?;
        }
        result.stages = result.compute(result.shader_modules[0])?;
        result.cull = result.compute(result.shader_modules[1])?;
        result.prefix = result.compute(result.shader_modules[2])?;
        Ok(result)
    }

    fn compute(&self, module: vk::ShaderModule) -> Result<vk::Pipeline, VulkanError> {
        let create = vk::ComputePipelineCreateInfo::default()
            .flags(vk::PipelineCreateFlags::DISPATCH_BASE)
            .layout(self.layout)
            .stage(vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::COMPUTE).module(module).name(c"main"));
        // SAFETY: Module and layout are valid. DISPATCH_BASE enables group coordinates as stage selectors.
        match unsafe { self.device.raw.create_compute_pipelines(vk::PipelineCache::null(), &[create], None) } {
            Ok(handles) => Ok(handles[0]),
            Err((handles, error)) => {
                for handle in handles {
                    // SAFETY: The driver returned a partial result owned by this call.
                    unsafe { self.device.raw.destroy_pipeline(handle, None) };
                }
                Err(error.into())
            }
        }
    }

    pub(crate) fn draws(&self, format: vk::Format) -> Result<[vk::Pipeline; 3], VulkanError> {
        let mut cache = self.draws.lock().unwrap();
        if let Some(&pipelines) = cache.get(&format) {
            return Ok(pipelines);
        }
        let mut modes = [vk::Pipeline::null(); 3];
        for mode in 0..3 {
            match self.graphics(format, mode as u32) {
                Ok(pipeline) => modes[mode] = pipeline,
                Err(error) => {
                    for created in modes {
                        // SAFETY: These pipelines have not been published or used.
                        unsafe { self.device.raw.destroy_pipeline(created, None) };
                    }
                    return Err(error);
                }
            }
        }
        cache.insert(format, modes);
        Ok(modes)
    }

    fn graphics(&self, format: vk::Format, mode: u32) -> Result<vk::Pipeline, VulkanError> {
        let map = [vk::SpecializationMapEntry::default().constant_id(0).offset(0).size(4)];
        let bytes = mode.to_ne_bytes();
        let specialization = vk::SpecializationInfo::default().map_entries(&map).data(&bytes);
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(self.shader_modules[3])
                .name(c"main")
                .specialization_info(&specialization),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(self.shader_modules[4])
                .name(c"main")
                .specialization_info(&specialization),
        ];
        let vertex = vk::PipelineVertexInputStateCreateInfo::default();
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .line_width(1.0)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let depth = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(mode != 2)
            .depth_compare_op(vk::CompareOp::LESS);
        let blend_attachments = [vk::PipelineColorBlendAttachmentState::default()
            .color_write_mask(vk::ColorComponentFlags::RGBA)
            .blend_enable(mode == 2)
            .src_color_blend_factor(vk::BlendFactor::ONE)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .alpha_blend_op(vk::BlendOp::ADD)];
        let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_attachments);
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        let formats = [format];
        let mut rendering =
            vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&formats).depth_attachment_format(DEPTH_FORMAT);
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&multisample)
            .depth_stencil_state(&depth)
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(self.layout)
            .push_next(&mut rendering);
        // SAFETY: Shader stages use this layout and Vulkan 1.3 dynamic rendering is enabled.
        match unsafe { self.device.raw.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None) } {
            Ok(handles) => Ok(handles[0]),
            Err((handles, error)) => {
                for handle in handles {
                    // SAFETY: The driver returned a partial result owned by this call.
                    unsafe { self.device.raw.destroy_pipeline(handle, None) };
                }
                Err(error.into())
            }
        }
    }
}

impl Drop for Pipelines {
    fn drop(&mut self) {
        // SAFETY: The context retires all commands before destroying this pipeline state.
        unsafe {
            let raw = &self.device.raw;
            for &pipeline in self.draws.get_mut().unwrap().values().flatten() {
                raw.destroy_pipeline(pipeline, None);
            }
            raw.destroy_pipeline(self.stages, None);
            raw.destroy_pipeline(self.cull, None);
            raw.destroy_pipeline(self.prefix, None);
            raw.destroy_pipeline_layout(self.layout, None);
            raw.destroy_descriptor_set_layout(self.textures, None);
            for shader in self.shader_modules {
                raw.destroy_shader_module(shader, None);
            }
        }
    }
}

const SPIRV: [&[u8]; 5] = [
    include_bytes!(concat!(env!("OUT_DIR"), "/stages.comp.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/cull.comp.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/prefix.comp.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/render.vert.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/render.frag.spv")),
];
