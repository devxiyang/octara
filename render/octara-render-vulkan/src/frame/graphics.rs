use super::{FramePush, textures::Textures};
use crate::{VulkanError, context::Device};
use ash::vk;
use std::{collections::HashMap, io::Cursor, sync::Arc};

pub(super) const GRAPHICS_STAGES: vk::ShaderStageFlags =
    vk::ShaderStageFlags::from_raw(vk::ShaderStageFlags::VERTEX.as_raw() | vk::ShaderStageFlags::FRAGMENT.as_raw());

pub(super) struct Graphics {
    device: Arc<Device>,
    pub(super) layout: vk::PipelineLayout,
    vertex: vk::ShaderModule,
    fragment: vk::ShaderModule,
    effect_vertex: vk::ShaderModule,
    effect_fragment: vk::ShaderModule,
    pub(super) textures: Textures,
    pipelines: HashMap<(vk::Format, Mode, bool), vk::Pipeline>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Mode {
    Draw,
    Cutout,
    Composite,
    Replace,
    Mask,
}

impl Graphics {
    pub(super) fn new(device: Arc<Device>, texture_limit: u32) -> Result<Self, VulkanError> {
        let textures = Textures::new(device.clone(), texture_limit)?;
        let mut result = Self {
            device,
            layout: vk::PipelineLayout::null(),
            vertex: vk::ShaderModule::null(),
            fragment: vk::ShaderModule::null(),
            effect_vertex: vk::ShaderModule::null(),
            effect_fragment: vk::ShaderModule::null(),
            textures,
            pipelines: HashMap::new(),
        };
        let push = [vk::PushConstantRange::default().stage_flags(GRAPHICS_STAGES).size(size_of::<FramePush>() as u32)];
        let sets = [result.textures.layout];
        // SAFETY: The push range fits the minimum Vulkan limit.
        result.layout = unsafe {
            result
                .device
                .raw
                .create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&push).set_layouts(&sets), None)
        }?;
        result.vertex = shader(&result.device, include_bytes!(concat!(env!("OUT_DIR"), "/frame_main.vert.spv")))?;
        result.fragment = shader(&result.device, include_bytes!(concat!(env!("OUT_DIR"), "/frame_main.frag.spv")))?;
        result.effect_vertex = shader(&result.device, include_bytes!(concat!(env!("OUT_DIR"), "/frame_effect.vert.spv")))?;
        result.effect_fragment = shader(&result.device, include_bytes!(concat!(env!("OUT_DIR"), "/frame_effect.frag.spv")))?;
        Ok(result)
    }

    pub(super) fn for_format(&mut self, format: vk::Format) -> Result<vk::Pipeline, VulkanError> {
        self.pipeline(format, Mode::Draw, false)
    }

    pub(super) fn draw_for_format(&mut self, format: vk::Format, cutout: bool, depth: bool) -> Result<vk::Pipeline, VulkanError> {
        self.pipeline(format, if cutout { Mode::Cutout } else { Mode::Draw }, depth)
    }

    pub(super) fn effect_for_format(&mut self, format: vk::Format, replace: bool, depth: bool) -> Result<vk::Pipeline, VulkanError> {
        self.pipeline(format, if replace { Mode::Replace } else { Mode::Composite }, depth)
    }

    pub(super) fn mask_for_format(&mut self, format: vk::Format) -> Result<vk::Pipeline, VulkanError> {
        self.pipeline(format, Mode::Mask, false)
    }

    fn pipeline(&mut self, format: vk::Format, mode: Mode, depth: bool) -> Result<vk::Pipeline, VulkanError> {
        if let Some(&pipeline) = self.pipelines.get(&(format, mode, depth)) {
            return Ok(pipeline);
        }
        let source = if mode == Mode::Cutout { vk::BlendFactor::ZERO } else { vk::BlendFactor::ONE };
        let combine = if mode == Mode::Mask { vk::BlendOp::MIN } else { vk::BlendOp::ADD };
        let color = vk::PipelineColorBlendAttachmentState::default()
            .color_write_mask(vk::ColorComponentFlags::RGBA)
            .blend_enable(mode != Mode::Replace)
            .src_color_blend_factor(source)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .src_alpha_blend_factor(source)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(combine)
            .alpha_blend_op(combine);
        let modules = if matches!(mode, Mode::Draw | Mode::Cutout) {
            [self.vertex, self.fragment]
        } else {
            [self.effect_vertex, self.effect_fragment]
        };
        let depth_mode = depth.then_some(mode == Mode::Cutout);
        let pipeline = graphics_pipeline(&self.device, self.layout, modules, format, color, depth_mode)?;
        self.pipelines.insert((format, mode, depth), pipeline);
        Ok(pipeline)
    }
}

impl Drop for Graphics {
    fn drop(&mut self) {
        // SAFETY: Frame slots retire before dropping their pipeline state.
        unsafe {
            for &pipeline in self.pipelines.values() {
                self.device.raw.destroy_pipeline(pipeline, None);
            }
            self.device.raw.destroy_shader_module(self.fragment, None);
            self.device.raw.destroy_shader_module(self.vertex, None);
            self.device.raw.destroy_shader_module(self.effect_fragment, None);
            self.device.raw.destroy_shader_module(self.effect_vertex, None);
            self.device.raw.destroy_pipeline_layout(self.layout, None);
        }
    }
}

pub(super) fn shader(device: &Device, bytes: &[u8]) -> Result<vk::ShaderModule, VulkanError> {
    let words = ash::util::read_spv(&mut Cursor::new(bytes)).map_err(|_| VulkanError::Invalid("invalid Vulkan frame shader module"))?;
    // SAFETY: Our shader modules are built for Vulkan 1.3.
    Ok(unsafe { device.raw.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None) }?)
}

pub(super) fn graphics_pipeline(
    device: &Device,
    layout: vk::PipelineLayout,
    [vert, frag]: [vk::ShaderModule; 2],
    format: vk::Format,
    color: vk::PipelineColorBlendAttachmentState,
    depth_write: Option<bool>,
) -> Result<vk::Pipeline, VulkanError> {
    let srgb = u32::from(matches!(format, vk::Format::B8G8R8A8_SRGB | vk::Format::R8G8B8A8_SRGB));
    let constants = [vk::SpecializationMapEntry::default().constant_id(0).offset(0).size(size_of::<u32>())];
    let specialization = vk::SpecializationInfo::default().map_entries(&constants).data(bytemuck::bytes_of(&srgb));
    let stages = [
        vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::VERTEX).module(vert).name(c"main"),
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::FRAGMENT)
            .module(frag)
            .name(c"main")
            .specialization_info(&specialization),
    ];
    let vertex = vk::PipelineVertexInputStateCreateInfo::default();
    let assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
    let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
    let raster = vk::PipelineRasterizationStateCreateInfo::default().polygon_mode(vk::PolygonMode::FILL).line_width(1.0);
    let multisample = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
    let bindings = [color];
    let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&bindings);
    let states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
    let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&states);
    let formats = [format];
    let mut rendering = vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&formats);
    if depth_write.is_some() {
        rendering.depth_attachment_format = super::effects::DEPTH_FORMAT;
    }
    let depth = vk::PipelineDepthStencilStateCreateInfo::default()
        .depth_test_enable(depth_write.is_some())
        .depth_write_enable(depth_write.unwrap_or(false))
        .depth_compare_op(vk::CompareOp::LESS_OR_EQUAL);
    let create = vk::GraphicsPipelineCreateInfo::default()
        .stages(&stages)
        .vertex_input_state(&vertex)
        .input_assembly_state(&assembly)
        .viewport_state(&viewport)
        .rasterization_state(&raster)
        .multisample_state(&multisample)
        .depth_stencil_state(&depth)
        .color_blend_state(&blend)
        .dynamic_state(&dynamic)
        .layout(layout)
        .push_next(&mut rendering);
    // SAFETY: The modules use this layout and the selected format is a color attachment.
    match unsafe { device.raw.create_graphics_pipelines(vk::PipelineCache::null(), &[create], None) } {
        Ok(pipelines) => Ok(pipelines[0]),
        Err((pipelines, error)) => {
            for pipeline in pipelines {
                // SAFETY: Any partial result is owned by this call.
                unsafe { device.raw.destroy_pipeline(pipeline, None) };
            }
            Err(error.into())
        }
    }
}
