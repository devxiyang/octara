use super::Target;
use crate::{
    GpuContext, VulkanError,
    context::Device,
    extensions::{DrawCheckpoints, DrawRecord},
    memory::{self, Buffer, Image},
    pipelines::DEPTH_FORMAT,
};
use ash::{util, vk};
use bytemuck::{Pod, Zeroable, bytes_of};
use octara_render::abi::{SceneRoot, SceneRootPush};
use std::{
    io::Cursor,
    sync::{Arc, Mutex},
};

pub(crate) const LINEAR_COLOR: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
const PUSH_STAGES: vk::ShaderStageFlags =
    vk::ShaderStageFlags::from_raw(vk::ShaderStageFlags::COMPUTE.as_raw() | vk::ShaderStageFlags::ALL_GRAPHICS.as_raw());

pub(crate) struct BackdropPipelines {
    device: Arc<Device>,
    range_set: vk::DescriptorSetLayout,
    draw_set: vk::DescriptorSetLayout,
    range_layout: vk::PipelineLayout,
    draw_layout: vk::PipelineLayout,
    range: vk::Pipeline,
    effect: vk::Pipeline,
    shades: [vk::ShaderModule; 3],
    resolve: Mutex<Vec<(vk::Format, vk::Pipeline)>>,
    sampler: vk::Sampler,
}

impl BackdropPipelines {
    pub(crate) fn new(device: Arc<Device>) -> Result<Self, VulkanError> {
        let mut pipelines = Self {
            device,
            range_set: vk::DescriptorSetLayout::null(),
            draw_set: vk::DescriptorSetLayout::null(),
            range_layout: vk::PipelineLayout::null(),
            draw_layout: vk::PipelineLayout::null(),
            range: vk::Pipeline::null(),
            effect: vk::Pipeline::null(),
            shades: [vk::ShaderModule::null(); 3],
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
            let sampler = vk::SamplerCreateInfo::default()
                .mag_filter(vk::Filter::LINEAR)
                .min_filter(vk::Filter::LINEAR)
                .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE);
            pipelines.sampler = raw.create_sampler(&sampler, None)?;
            for (shader, bytes) in pipelines.shades.iter_mut().zip(SPIRV) {
                let data = util::read_spv(&mut Cursor::new(bytes)).map_err(|_| VulkanError::Invalid("invalid Vulkan backdrop module"))?;
                *shader = raw.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&data), None)?;
            }
            let compute = [vk::ComputePipelineCreateInfo::default()
                .layout(pipelines.range_layout)
                .stage(vk::PipelineShaderStageCreateInfo::default().stage(stage).module(pipelines.shades[0]).name(c"main"))];
            pipelines.range = created(raw, raw.create_compute_pipelines(vk::PipelineCache::null(), &compute, None))?;
        }
        pipelines.effect = pipelines.graphics(LINEAR_COLOR, false)?;
        Ok(pipelines)
    }

    pub(crate) fn resolve(&self, format: vk::Format) -> Result<vk::Pipeline, VulkanError> {
        let mut cache = self.resolve.lock().unwrap();
        if let Some((_, pipeline)) = cache.iter().find(|(existing, _)| *existing == format) {
            return Ok(*pipeline);
        }
        let pipeline = self.graphics(format, true)?;
        cache.push((format, pipeline));
        Ok(pipeline)
    }

    fn graphics(&self, format: vk::Format, resolve: bool) -> Result<vk::Pipeline, VulkanError> {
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
                .module(self.shades[2])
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
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&samples)
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(self.draw_layout)
            .push_next(&mut rendering);
        let raw = &self.device.raw;
        // SAFETY: The pipeline has one color attachment and no depth or stencil attachment.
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
            raw.destroy_pipeline_layout(self.range_layout, None);
            raw.destroy_pipeline_layout(self.draw_layout, None);
            raw.destroy_descriptor_set_layout(self.range_set, None);
            raw.destroy_descriptor_set_layout(self.draw_set, None);
            raw.destroy_sampler(self.sampler, None);
            for shader in self.shades {
                raw.destroy_shader_module(shader, None);
            }
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SplitInput {
    references: u64,
    roots: u64,
    arguments: u64,
    count: u32,
    _pad: u32,
}

pub(super) struct BackdropFrame {
    device: Arc<Device>,
    extent: vk::Extent2D,
    references: Vec<u32>,
    _references: Buffer,
    _input: Buffer,
    _operations: Buffer,
    roots: Buffer,
    arguments: Buffer,
    working: Image,
    previous: Image,
    depth: Image,
    pool: vk::DescriptorPool,
    split: vk::DescriptorSet,
    draws: Vec<vk::DescriptorSet>,
}

impl BackdropFrame {
    pub(super) fn matches(&self, extent: vk::Extent2D, records: &[DrawRecord]) -> bool {
        self.extent == extent && self.references.iter().copied().eq(records.iter().map(|record| record.reference))
    }

    pub(super) fn new(context: &GpuContext, extent: vk::Extent2D, references: &[u32]) -> Result<Self, VulkanError> {
        let device = &context.device;
        let color = vk::ImageAspectFlags::COLOR;
        let storage = vk::BufferUsageFlags::STORAGE_BUFFER;
        let working = Image::new(
            device,
            extent,
            LINEAR_COLOR,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::SAMPLED,
            color,
        )?;
        let previous = Image::new(device, extent, LINEAR_COLOR, vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED, color)?;
        let depth = Image::new(device, extent, DEPTH_FORMAT, vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT, vk::ImageAspectFlags::DEPTH)?;
        let count = references.len() as u32;
        let segments = (u64::from(count) + 1) * 3;
        let roots = Buffer::new(device, segments * size_of::<SceneRoot>() as u64, storage, false)?;
        let arguments = Buffer::new(device, segments * 20, storage | vk::BufferUsageFlags::INDIRECT_BUFFER, false)?;
        let mut refs = Buffer::new(device, u64::from(count) * 4, storage, true)?;
        refs.write(references);
        let mut input = Buffer::new(device, size_of::<SplitInput>() as u64, storage, true)?;
        input.write(&[SplitInput { references: refs.address, roots: roots.address, arguments: arguments.address, count, _pad: 0 }]);
        let stride = 16_u64.max(device.limits.min_storage_buffer_offset_alignment);
        let mut operations = Buffer::new(device, (u64::from(count) + 1) * stride, storage, true)?;
        for (index, &reference) in references.iter().chain([&0_u32]).enumerate() {
            operations.write_at(index * stride as usize, &[reference, 0, 0, 0]);
        }
        let sizes = [
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER).descriptor_count(count + 1),
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::STORAGE_BUFFER).descriptor_count(count + 2),
        ];
        let create = vk::DescriptorPoolCreateInfo::default().max_sets(count + 2).pool_sizes(&sizes);
        // SAFETY: The pool belongs to this device and starts empty.
        let pool = unsafe { device.raw.create_descriptor_pool(&create, None) }?;
        let mut frame = Self {
            device: device.clone(),
            extent,
            references: references.to_vec(),
            _references: refs,
            _input: input,
            _operations: operations,
            roots,
            arguments,
            working,
            previous,
            depth,
            pool,
            split: vk::DescriptorSet::null(),
            draws: Vec::new(),
        };
        frame.descriptors(&context.backdrop, stride)?;
        Ok(frame)
    }

    fn descriptors(&mut self, pipelines: &BackdropPipelines, stride: u64) -> Result<(), VulkanError> {
        let raw = &self.device.raw;
        let mut layouts = vec![pipelines.draw_set; self.references.len() + 2];
        layouts[0] = pipelines.range_set;
        let allocate = vk::DescriptorSetAllocateInfo::default().descriptor_pool(self.pool).set_layouts(&layouts);
        // SAFETY: Descriptor sets are fresh and belong to the context's layout.
        let mut sets = unsafe { raw.allocate_descriptor_sets(&allocate) }?;
        self.split = sets.remove(0);
        self.draws = sets;
        let input = [vk::DescriptorBufferInfo::default().buffer(self._input.raw).range(self._input.size)];
        let write = vk::WriteDescriptorSet::default()
            .dst_set(self.split)
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
            .buffer_info(&input);
        unsafe { raw.update_descriptor_sets(&[write], &[]) };
        for (slot, &set) in self.draws.iter().enumerate() {
            let source = if slot == self.references.len() { self.working.view } else { self.previous.view };
            let binding = [vk::DescriptorImageInfo::default()
                .sampler(pipelines.sampler)
                .image_view(source)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
            let operation = [vk::DescriptorBufferInfo::default().buffer(self._operations.raw).offset(slot as u64 * stride).range(16)];
            let writes = [
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                    .image_info(&binding),
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(1)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(&operation),
            ];
            unsafe { raw.update_descriptor_sets(&writes, &[]) };
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn record(
        &self,
        context: &GpuContext,
        command: vk::CommandBuffer,
        target: &Target<'_>,
        scene_root: u64,
        draw_pipelines: [vk::Pipeline; 3],
        resolve: vk::Pipeline,
        sets: &[vk::DescriptorSet],
        extensions: &DrawCheckpoints,
        clear: [f32; 4],
    ) {
        let raw = &context.device.raw;
        let pipelines = &context.backdrop;
        let scene_stages = crate::pipelines::pipeline_stages(&context.device);
        let region = vk::Rect2D { offset: vk::Offset2D::default(), extent: self.extent };
        let viewport = vk::Viewport::default().width(self.extent.width as f32).height(self.extent.height as f32).max_depth(1.0);
        let color = vk::ImageAspectFlags::COLOR;
        let depth = vk::ImageAspectFlags::DEPTH;
        let color_dst = (
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags2::COLOR_ATTACHMENT_READ | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        );
        let undefined = (
            vk::ImageLayout::UNDEFINED,
            vk::PipelineStageFlags2::ALL_COMMANDS,
            vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE,
        );
        let depth_dst = (
            vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
            vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
            vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
        );
        let source =
            (vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL, vk::PipelineStageFlags2::FRAGMENT_SHADER, vk::AccessFlags2::SHADER_SAMPLED_READ);
        // SAFETY: The caller owns recording and retains all window and context resources through completion.
        unsafe {
            raw.cmd_bind_pipeline(command, vk::PipelineBindPoint::COMPUTE, pipelines.range);
            raw.cmd_bind_descriptor_sets(command, vk::PipelineBindPoint::COMPUTE, pipelines.range_layout, 0, &[self.split], &[]);
            raw.cmd_push_constants(
                command,
                pipelines.range_layout,
                PUSH_STAGES,
                0,
                bytes_of(&SceneRootPush { scene_root_ptr: scene_root }),
            );
            raw.cmd_dispatch(command, (self.references.len() as u32 + 1).div_ceil(64), 1, 1);
            let range_barrier = [vk::MemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::DRAW_INDIRECT | vk::PipelineStageFlags2::VERTEX_SHADER)
                .dst_access_mask(vk::AccessFlags2::INDIRECT_COMMAND_READ | vk::AccessFlags2::SHADER_STORAGE_READ)];
            raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().memory_barriers(&range_barrier));
            let transitions = [
                memory::image_barrier(self.working.raw, color, undefined, color_dst),
                memory::image_barrier(self.depth.raw, depth, undefined, depth_dst),
            ];
            raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&transitions));
            for segment in 0..=self.references.len() {
                let load = if segment == 0 { vk::AttachmentLoadOp::CLEAR } else { vk::AttachmentLoadOp::LOAD };
                let colors = [vk::RenderingAttachmentInfo::default()
                    .image_view(self.working.view)
                    .image_layout(color_dst.0)
                    .load_op(load)
                    .store_op(vk::AttachmentStoreOp::STORE)
                    .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: clear } })];
                let depth_attachment = vk::RenderingAttachmentInfo::default()
                    .image_view(self.depth.view)
                    .image_layout(depth_dst.0)
                    .load_op(load)
                    .store_op(vk::AttachmentStoreOp::STORE)
                    .clear_value(vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 1., stencil: 0 } });
                raw.cmd_begin_rendering(
                    command,
                    &vk::RenderingInfo::default()
                        .render_area(region)
                        .layer_count(1)
                        .color_attachments(&colors)
                        .depth_attachment(&depth_attachment),
                );
                raw.cmd_set_viewport(command, 0, &[viewport]);
                raw.cmd_set_scissor(command, 0, &[region]);
                raw.cmd_bind_descriptor_sets(command, vk::PipelineBindPoint::GRAPHICS, context.pipelines.layout, 0, sets, &[]);
                for (mode, pipeline) in draw_pipelines.into_iter().enumerate() {
                    let index = (segment * 3 + mode) as u64;
                    let pointer = SceneRootPush { scene_root_ptr: self.roots.address + index * size_of::<SceneRoot>() as u64 };
                    raw.cmd_push_constants(command, context.pipelines.layout, scene_stages, 0, bytes_of(&pointer));
                    raw.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, pipeline);
                    raw.cmd_draw_indirect_count(command, self.arguments.raw, index * 20, self.arguments.raw, index * 20 + 16, 1, 16);
                }
                let extension = extensions
                    .records
                    .get(segment)
                    .is_some_and(|record| record.kind != octara_render::abi::PrimKind::BackdropEffect as u32);
                if extension {
                    raw.cmd_push_constants(
                        command,
                        context.pipelines.layout,
                        scene_stages,
                        0,
                        bytes_of(&SceneRootPush { scene_root_ptr: scene_root }),
                    );
                    extensions.draw_extension(context, command, segment);
                }
                raw.cmd_end_rendering(command);
                if segment == self.references.len() {
                    break;
                }
                if extension {
                    let resume = [
                        memory::image_barrier(self.working.raw, color, color_dst, color_dst),
                        memory::image_barrier(self.depth.raw, depth, depth_dst, depth_dst),
                    ];
                    raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&resume));
                    continue;
                }
                let to_copy = (vk::ImageLayout::TRANSFER_SRC_OPTIMAL, vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_READ);
                let copy_target = (vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_WRITE);
                let copy_barriers = [
                    memory::image_barrier(self.working.raw, color, color_dst, to_copy),
                    memory::image_barrier(self.previous.raw, color, undefined, copy_target),
                    memory::image_barrier(self.depth.raw, depth, depth_dst, depth_dst),
                ];
                raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&copy_barriers));
                let copy = vk::ImageCopy::default()
                    .src_subresource(memory::layers(color))
                    .dst_subresource(memory::layers(color))
                    .extent(vk::Extent3D { width: self.extent.width, height: self.extent.height, depth: 1 });
                raw.cmd_copy_image(command, self.working.raw, to_copy.0, self.previous.raw, copy_target.0, &[copy]);
                let effect_barriers = [
                    memory::image_barrier(self.working.raw, color, to_copy, color_dst),
                    memory::image_barrier(self.previous.raw, color, copy_target, source),
                ];
                raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&effect_barriers));
                draw_filter(
                    raw,
                    command,
                    pipelines,
                    self.working.view,
                    pipelines.effect,
                    self.draws[segment],
                    region,
                    viewport,
                    scene_root,
                );
                let resume = [memory::image_barrier(self.working.raw, color, color_dst, color_dst)];
                raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&resume));
            }
            let finish = [
                memory::image_barrier(self.working.raw, color, color_dst, source),
                memory::image_barrier(target.image, color, undefined, color_dst),
            ];
            raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&finish));
            draw_filter(raw, command, pipelines, target.view, resolve, self.draws[self.references.len()], region, viewport, scene_root);
        }
    }
}

impl Drop for BackdropFrame {
    fn drop(&mut self) {
        // SAFETY: The window owns and fences all submissions that could reference these descriptors.
        unsafe { self.device.raw.destroy_descriptor_pool(self.pool, None) }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_filter(
    raw: &ash::Device,
    command: vk::CommandBuffer,
    pipelines: &BackdropPipelines,
    target: vk::ImageView,
    pipeline: vk::Pipeline,
    set: vk::DescriptorSet,
    region: vk::Rect2D,
    viewport: vk::Viewport,
    scene_root: u64,
) {
    let colors = [vk::RenderingAttachmentInfo::default()
        .image_view(target)
        .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .load_op(vk::AttachmentLoadOp::LOAD)
        .store_op(vk::AttachmentStoreOp::STORE)];
    // SAFETY: The source and output images do not alias, and the caller has transitioned both layouts.
    unsafe {
        raw.cmd_begin_rendering(command, &vk::RenderingInfo::default().render_area(region).layer_count(1).color_attachments(&colors));
        raw.cmd_set_viewport(command, 0, &[viewport]);
        raw.cmd_set_scissor(command, 0, &[region]);
        raw.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, pipeline);
        raw.cmd_bind_descriptor_sets(command, vk::PipelineBindPoint::GRAPHICS, pipelines.draw_layout, 0, &[set], &[]);
        raw.cmd_push_constants(command, pipelines.draw_layout, PUSH_STAGES, 0, bytes_of(&SceneRootPush { scene_root_ptr: scene_root }));
        raw.cmd_draw(command, 6, 1, 0, 0);
        raw.cmd_end_rendering(command);
    }
}

const SPIRV: [&[u8]; 3] = [
    include_bytes!(concat!(env!("OUT_DIR"), "/backdrop_ranges.comp.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/backdrop.vert.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/backdrop.frag.spv")),
];
