use super::Target;
use crate::{
    GpuContext, VulkanError,
    context::Device,
    extensions::{DrawCheckpoints, DrawRecord},
    memory::{self, Buffer, Image},
    pipelines::DEPTH_FORMAT,
};
use ash::vk;
use bytemuck::{Pod, Zeroable, bytes_of};
use octara_render::abi::{PrimKind, SceneRoot, SceneRootPush};
use std::sync::Arc;

mod pipelines;
use pipelines::PUSH_STAGES;
pub(crate) use pipelines::{BackdropPipelines, LINEAR_COLOR};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SplitInput {
    references: u64,
    roots: u64,
    arguments: u64,
    count: u32,
    _pad: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Extension,
    Local,
    Spatial,
}

impl From<&DrawRecord> for Operation {
    fn from(record: &DrawRecord) -> Self {
        if record.kind != PrimKind::BackdropEffect as u32 {
            Self::Extension
        } else if record.is_local_backdrop() {
            Self::Local
        } else {
            Self::Spatial
        }
    }
}

pub(super) struct BackdropFrame {
    device: Arc<Device>,
    extent: vk::Extent2D,
    checkpoints: Vec<(u32, Operation)>,
    _references: Buffer,
    _input: Buffer,
    _operations: Buffer,
    roots: Buffer,
    arguments: Buffer,
    working: Image,
    previous: Option<Image>,
    depth: Image,
    color_layout: vk::ImageLayout,
    pool: vk::DescriptorPool,
    split: vk::DescriptorSet,
    draws: Vec<vk::DescriptorSet>,
}

impl BackdropFrame {
    pub(super) fn matches(&self, extent: vk::Extent2D, records: &[DrawRecord]) -> bool {
        self.extent == extent && self.checkpoints.iter().copied().eq(Self::checkpoints(records))
    }

    fn checkpoints(records: &[DrawRecord]) -> impl Iterator<Item = (u32, Operation)> {
        records.iter().map(|record| (record.reference, Operation::from(record)))
    }

    pub(super) fn new(context: &GpuContext, extent: vk::Extent2D, records: &[DrawRecord]) -> Result<Self, VulkanError> {
        let device = &context.device;
        let color = vk::ImageAspectFlags::COLOR;
        let storage = vk::BufferUsageFlags::STORAGE_BUFFER;
        let checkpoints: Vec<_> = Self::checkpoints(records).collect();
        let local_count = checkpoints.iter().filter(|(_, operation)| *operation == Operation::Local).count() as u32;
        let has_spatial = checkpoints.iter().any(|(_, operation)| *operation == Operation::Spatial);
        let mut usage = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED;
        let color_layout = if local_count > 0 {
            usage |= vk::ImageUsageFlags::INPUT_ATTACHMENT;
            vk::ImageLayout::RENDERING_LOCAL_READ_KHR
        } else {
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL
        };
        let mut depth_usage = vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT;
        let previous = if has_spatial {
            usage |= vk::ImageUsageFlags::TRANSFER_SRC;
            Some(Image::new(device, extent, LINEAR_COLOR, vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED, color)?)
        } else {
            depth_usage |= vk::ImageUsageFlags::TRANSIENT_ATTACHMENT;
            None
        };
        let working = Image::new(device, extent, LINEAR_COLOR, usage, color)?;
        let depth = Image::new(device, extent, DEPTH_FORMAT, depth_usage, vk::ImageAspectFlags::DEPTH)?;
        let count = checkpoints.len() as u32;
        let segments = (u64::from(count) + 1) * 3;
        let roots = Buffer::new(device, segments * size_of::<SceneRoot>() as u64, storage, false)?;
        let arguments = Buffer::new(device, segments * 20, storage | vk::BufferUsageFlags::INDIRECT_BUFFER, false)?;
        let mut refs = Buffer::new(device, u64::from(count) * 4, storage, true)?;
        for (index, &(reference, _)) in checkpoints.iter().enumerate() {
            refs.write_at(index * 4, &[reference]);
        }
        let mut input = Buffer::new(device, size_of::<SplitInput>() as u64, storage, true)?;
        input.write(&[SplitInput { references: refs.address, roots: roots.address, arguments: arguments.address, count, _pad: 0 }]);
        let stride = 16_u64.max(device.limits.min_storage_buffer_offset_alignment);
        let mut operations = Buffer::new(device, (u64::from(count) + 1) * stride, storage, true)?;
        for (index, &(reference, _)) in checkpoints.iter().chain([&(0, Operation::Extension)]).enumerate() {
            operations.write_at(index * stride as usize, &[reference, 0, 0, 0]);
        }
        let sizes = [
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER).descriptor_count(count + 1),
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::STORAGE_BUFFER).descriptor_count(count + 2),
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::INPUT_ATTACHMENT).descriptor_count(local_count),
        ];
        let sizes = &sizes[..if local_count > 0 { 3 } else { 2 }];
        let create = vk::DescriptorPoolCreateInfo::default().max_sets(count + 2).pool_sizes(sizes);
        // SAFETY: The pool belongs to this device and starts empty.
        let pool = unsafe { device.raw.create_descriptor_pool(&create, None) }?;
        let mut frame = Self {
            device: device.clone(),
            extent,
            checkpoints,
            _references: refs,
            _input: input,
            _operations: operations,
            roots,
            arguments,
            working,
            previous,
            depth,
            color_layout,
            pool,
            split: vk::DescriptorSet::null(),
            draws: Vec::new(),
        };
        frame.descriptors(&context.paged().backdrop, stride)?;
        Ok(frame)
    }

    fn descriptors(&mut self, pipelines: &BackdropPipelines, stride: u64) -> Result<(), VulkanError> {
        let raw = &self.device.raw;
        let mut layouts = vec![pipelines.draw_set; self.checkpoints.len() + 2];
        layouts[0] = pipelines.range_set;
        for (index, &(_, operation)) in self.checkpoints.iter().enumerate() {
            if operation == Operation::Local {
                layouts[index + 1] = pipelines.local_set;
            }
        }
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
            let (source, descriptor_type, layout) = match self.checkpoints.get(slot).map(|&(_, operation)| operation) {
                Some(Operation::Extension) => continue,
                Some(Operation::Local) => (self.working.view, vk::DescriptorType::INPUT_ATTACHMENT, self.color_layout),
                Some(Operation::Spatial) => (
                    self.previous.as_ref().expect("spatial backdrop image").view,
                    vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                ),
                None => (self.working.view, vk::DescriptorType::COMBINED_IMAGE_SAMPLER, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL),
            };
            let binding = [vk::DescriptorImageInfo::default().sampler(pipelines.sampler).image_view(source).image_layout(layout)];
            let operation = [vk::DescriptorBufferInfo::default().buffer(self._operations.raw).offset(slot as u64 * stride).range(16)];
            let writes = [
                vk::WriteDescriptorSet::default().dst_set(set).dst_binding(0).descriptor_type(descriptor_type).image_info(&binding),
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
        let pipelines = &context.paged().backdrop;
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
        let mut working = (self.color_layout, color_dst.1, color_dst.2);
        if self.color_layout == vk::ImageLayout::RENDERING_LOCAL_READ_KHR {
            working.1 |= vk::PipelineStageFlags2::FRAGMENT_SHADER;
            working.2 |= vk::AccessFlags2::INPUT_ATTACHMENT_READ;
        }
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
            raw.cmd_dispatch(command, (self.checkpoints.len() as u32 + 1).div_ceil(64), 1, 1);
            let range_barrier = [vk::MemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::DRAW_INDIRECT | vk::PipelineStageFlags2::VERTEX_SHADER)
                .dst_access_mask(vk::AccessFlags2::INDIRECT_COMMAND_READ | vk::AccessFlags2::SHADER_STORAGE_READ)];
            raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().memory_barriers(&range_barrier));
            let transitions = [
                memory::image_barrier(self.working.raw, color, undefined, working),
                memory::image_barrier(self.depth.raw, depth, undefined, depth_dst),
            ];
            raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&transitions));
            let mut open = false;
            for segment in 0..=self.checkpoints.len() {
                if !open {
                    let load = if segment == 0 { vk::AttachmentLoadOp::CLEAR } else { vk::AttachmentLoadOp::LOAD };
                    let colors = [vk::RenderingAttachmentInfo::default()
                        .image_view(self.working.view)
                        .image_layout(working.0)
                        .load_op(load)
                        .store_op(vk::AttachmentStoreOp::STORE)
                        .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: clear } })];
                    let depth_attachment = vk::RenderingAttachmentInfo::default()
                        .image_view(self.depth.view)
                        .image_layout(depth_dst.0)
                        .load_op(load)
                        .store_op(if self.previous.is_some() { vk::AttachmentStoreOp::STORE } else { vk::AttachmentStoreOp::DONT_CARE })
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
                    open = true;
                }
                raw.cmd_bind_descriptor_sets(command, vk::PipelineBindPoint::GRAPHICS, context.paged().pipelines.layout, 0, sets, &[]);
                for (mode, pipeline) in draw_pipelines.into_iter().enumerate() {
                    let index = (segment * 3 + mode) as u64;
                    let pointer = SceneRootPush { scene_root_ptr: self.roots.address + index * size_of::<SceneRoot>() as u64 };
                    raw.cmd_push_constants(command, context.paged().pipelines.layout, scene_stages, 0, bytes_of(&pointer));
                    raw.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, pipeline);
                    raw.cmd_draw_indirect_count(command, self.arguments.raw, index * 20, self.arguments.raw, index * 20 + 16, 1, 16);
                }
                match self.checkpoints.get(segment).map(|&(_, operation)| operation) {
                    Some(Operation::Extension) => {
                        raw.cmd_push_constants(
                            command,
                            context.paged().pipelines.layout,
                            scene_stages,
                            0,
                            bytes_of(&SceneRootPush { scene_root_ptr: scene_root }),
                        );
                        extensions.draw_extension(context, command, segment);
                        continue;
                    }
                    Some(Operation::Local) => {
                        let before = [vk::MemoryBarrier2::default()
                            .src_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
                            .src_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_WRITE)
                            .dst_stage_mask(vk::PipelineStageFlags2::FRAGMENT_SHADER)
                            .dst_access_mask(vk::AccessFlags2::INPUT_ATTACHMENT_READ)];
                        raw.cmd_pipeline_barrier2(
                            command,
                            &vk::DependencyInfo::default().dependency_flags(vk::DependencyFlags::BY_REGION).memory_barriers(&before),
                        );
                        record_filter(raw, command, pipelines.local_layout, pipelines.local_effect, self.draws[segment], scene_root);
                        let after = [vk::MemoryBarrier2::default()
                            .src_stage_mask(vk::PipelineStageFlags2::FRAGMENT_SHADER)
                            .src_access_mask(vk::AccessFlags2::INPUT_ATTACHMENT_READ)
                            .dst_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
                            .dst_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_WRITE)];
                        raw.cmd_pipeline_barrier2(
                            command,
                            &vk::DependencyInfo::default().dependency_flags(vk::DependencyFlags::BY_REGION).memory_barriers(&after),
                        );
                        continue;
                    }
                    None => {
                        raw.cmd_end_rendering(command);
                        break;
                    }
                    Some(Operation::Spatial) => raw.cmd_end_rendering(command),
                }
                open = false;
                let previous = self.previous.as_ref().expect("spatial backdrop image");
                let to_copy = (vk::ImageLayout::TRANSFER_SRC_OPTIMAL, vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_READ);
                let copy_target = (vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_WRITE);
                let copy_barriers = [
                    memory::image_barrier(self.working.raw, color, working, to_copy),
                    memory::image_barrier(previous.raw, color, undefined, copy_target),
                    memory::image_barrier(self.depth.raw, depth, depth_dst, depth_dst),
                ];
                raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&copy_barriers));
                let copy = vk::ImageCopy::default()
                    .src_subresource(memory::layers(color))
                    .dst_subresource(memory::layers(color))
                    .extent(vk::Extent3D { width: self.extent.width, height: self.extent.height, depth: 1 });
                raw.cmd_copy_image(command, self.working.raw, to_copy.0, previous.raw, copy_target.0, &[copy]);
                let effect_barriers = [
                    memory::image_barrier(self.working.raw, color, to_copy, working),
                    memory::image_barrier(previous.raw, color, copy_target, source),
                ];
                raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&effect_barriers));
                draw_filter(
                    raw,
                    command,
                    pipelines,
                    self.working.view,
                    working.0,
                    pipelines.effect,
                    self.draws[segment],
                    region,
                    viewport,
                    scene_root,
                );
                let resume = [memory::image_barrier(self.working.raw, color, working, working)];
                raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&resume));
            }
            let finish = [
                memory::image_barrier(self.working.raw, color, working, source),
                memory::image_barrier(target.image, color, undefined, color_dst),
            ];
            raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&finish));
            draw_filter(
                raw,
                command,
                pipelines,
                target.view,
                color_dst.0,
                resolve,
                self.draws[self.checkpoints.len()],
                region,
                viewport,
                scene_root,
            );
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
    layout: vk::ImageLayout,
    pipeline: vk::Pipeline,
    set: vk::DescriptorSet,
    region: vk::Rect2D,
    viewport: vk::Viewport,
    scene_root: u64,
) {
    let colors = [vk::RenderingAttachmentInfo::default()
        .image_view(target)
        .image_layout(layout)
        .load_op(vk::AttachmentLoadOp::LOAD)
        .store_op(vk::AttachmentStoreOp::STORE)];
    // SAFETY: The source and output images do not alias, and the caller has transitioned both layouts.
    unsafe {
        raw.cmd_begin_rendering(command, &vk::RenderingInfo::default().render_area(region).layer_count(1).color_attachments(&colors));
        raw.cmd_set_viewport(command, 0, &[viewport]);
        raw.cmd_set_scissor(command, 0, &[region]);
        record_filter(raw, command, pipelines.draw_layout, pipeline, set, scene_root);
        raw.cmd_end_rendering(command);
    }
}

unsafe fn record_filter(
    raw: &ash::Device,
    command: vk::CommandBuffer,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    set: vk::DescriptorSet,
    scene_root: u64,
) {
    // SAFETY: The caller has begun a rendering scope with the pipeline's attachments and set layout.
    unsafe {
        raw.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, pipeline);
        raw.cmd_bind_descriptor_sets(command, vk::PipelineBindPoint::GRAPHICS, layout, 0, &[set], &[]);
        raw.cmd_push_constants(command, layout, PUSH_STAGES, 0, bytes_of(&SceneRootPush { scene_root_ptr: scene_root }));
        raw.cmd_draw(command, 6, 1, 0, 0);
    }
}
