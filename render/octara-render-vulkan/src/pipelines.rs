use crate::{VulkanError, context::Device, glyphs::ATLAS_LAYERS};
use ash::vk::TaggedStructure;
use ash::{util, vk};
use octara_render::capabilities::VULKAN_BINDLESS_SAMPLED_IMAGES;
use std::{
    collections::HashMap,
    io::Cursor,
    sync::{Arc, Mutex},
};

pub(crate) const DEPTH_FORMAT: vk::Format = vk::Format::D16_UNORM;

pub(crate) struct Pipelines {
    device: Arc<Device>,
    pub(crate) textures: vk::DescriptorSetLayout,
    pub(crate) glyph_atlas: vk::DescriptorSetLayout,
    pub(crate) texture_limit: u32,
    pub(crate) layout: vk::PipelineLayout,
    pub(crate) stages: vk::Pipeline,
    pub(crate) cull: vk::Pipeline,
    pub(crate) prefix: vk::Pipeline,
    pub(crate) atlas_prepare: vk::Pipeline,
    pub(crate) atlas_draws: [vk::Pipeline; ATLAS_LAYERS as usize],
    shader_modules: [vk::ShaderModule; 8],
    draws: Mutex<HashMap<vk::Format, [vk::Pipeline; 3]>>,
}

impl Pipelines {
    pub(crate) fn new(device: Arc<Device>) -> Result<Self, VulkanError> {
        let texture_limit = VULKAN_BINDLESS_SAMPLED_IMAGES;
        let mut result = Self {
            device,
            textures: vk::DescriptorSetLayout::null(),
            glyph_atlas: vk::DescriptorSetLayout::null(),
            texture_limit,
            layout: vk::PipelineLayout::null(),
            stages: vk::Pipeline::null(),
            cull: vk::Pipeline::null(),
            prefix: vk::Pipeline::null(),
            atlas_prepare: vk::Pipeline::null(),
            atlas_draws: [vk::Pipeline::null(); ATLAS_LAYERS as usize],
            shader_modules: [vk::ShaderModule::null(); 8],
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
        let flags = [
            vk::DescriptorBindingFlags::PARTIALLY_BOUND | vk::DescriptorBindingFlags::UPDATE_AFTER_BIND,
            vk::DescriptorBindingFlags::empty(),
        ];
        let mut binding_flags = vk::DescriptorSetLayoutBindingFlagsCreateInfo::default().binding_flags(&flags);
        let descriptor = vk::DescriptorSetLayoutCreateInfo::default()
            .flags(vk::DescriptorSetLayoutCreateFlags::UPDATE_AFTER_BIND_POOL)
            .bindings(&bindings)
            .push(&mut binding_flags);
        let raw = &result.device.raw;
        // SAFETY: The chosen features and descriptor counts fit this device.
        result.textures = unsafe { raw.create_descriptor_set_layout(&descriptor, None) }?;
        let glyph_bindings = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
            .descriptor_count(ATLAS_LAYERS)
            .stage_flags(stage)];
        let glyph_flags = [vk::DescriptorBindingFlags::PARTIALLY_BOUND];
        let mut glyph_binding_flags = vk::DescriptorSetLayoutBindingFlagsCreateInfo::default().binding_flags(&glyph_flags);
        let descriptor = vk::DescriptorSetLayoutCreateInfo::default().bindings(&glyph_bindings).push(&mut glyph_binding_flags);
        // SAFETY: The atlas consumes a bounded number of sampled images on the same device.
        result.glyph_atlas = unsafe { raw.create_descriptor_set_layout(&descriptor, None) }?;
        let layouts = [result.textures, result.glyph_atlas];
        let push = [vk::PushConstantRange::default().size(8).stage_flags(pipeline_stages(&result.device))];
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
        result.atlas_prepare = result.compute(result.shader_modules[5])?;
        for layer in 0..ATLAS_LAYERS {
            result.atlas_draws[layer as usize] = result.atlas_graphics(layer)?;
        }
        Ok(result)
    }

    pub(crate) fn material_vertex(&self) -> vk::ShaderModule {
        self.shader_modules[3]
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

    fn atlas_graphics(&self, layer: u32) -> Result<vk::Pipeline, VulkanError> {
        let map = [vk::SpecializationMapEntry::default().constant_id(0).offset(0).size(4)];
        let bytes = layer.to_ne_bytes();
        let specialization = vk::SpecializationInfo::default().map_entries(&map).data(&bytes);
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(self.shader_modules[6])
                .name(c"main")
                .specialization_info(&specialization),
            vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::FRAGMENT).module(self.shader_modules[7]).name(c"main"),
        ];
        let vertex = vk::PipelineVertexInputStateCreateInfo::default();
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default().polygon_mode(vk::PolygonMode::FILL).line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let color = [vk::PipelineColorBlendAttachmentState::default().color_write_mask(vk::ColorComponentFlags::R)];
        let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&color);
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        let formats = [vk::Format::R8_UNORM];
        let mut rendering = vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&formats);
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&multisample)
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(self.layout)
            .push(&mut rendering);
        // SAFETY: This pipeline uses a single native R8 color attachment and no depth attachment.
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
            .push(&mut rendering);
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
            raw.destroy_pipeline(self.atlas_prepare, None);
            for pipeline in self.atlas_draws {
                raw.destroy_pipeline(pipeline, None);
            }
            raw.destroy_pipeline_layout(self.layout, None);
            raw.destroy_descriptor_set_layout(self.textures, None);
            raw.destroy_descriptor_set_layout(self.glyph_atlas, None);
            for shader in self.shader_modules {
                raw.destroy_shader_module(shader, None);
            }
        }
    }
}

const SPIRV: [&[u8]; 8] = [
    include_bytes!(concat!(env!("OUT_DIR"), "/stages.comp.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/cull.comp.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/prefix.comp.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/render.vert.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/render.frag.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/atlas_prepare.comp.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/atlas.vert.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/atlas.frag.spv")),
];

pub(crate) fn pipeline_stages(device: &Device) -> vk::ShaderStageFlags {
    let mut stages = vk::ShaderStageFlags::COMPUTE | vk::ShaderStageFlags::ALL_GRAPHICS;
    if device.mesh_shader.is_some() {
        stages |= vk::ShaderStageFlags::MESH_EXT;
    }
    if device.task_shader {
        stages |= vk::ShaderStageFlags::TASK_EXT;
    }
    stages
}
