use crate::{
    AcquiredImage, GpuContext, Submission, VulkanError,
    context::Commands,
    memory::{self, Buffer, Image},
    pipelines::DEPTH_FORMAT,
    scene::{SceneBuffers, indirect_words},
};
use ash::vk;
use octara_render::{
    GpuScene,
    abi::{GpuFrameFeedback, SCENE_PICKING, SceneRootPush, WorldSpatial},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const WORKGROUP_SIZE: u32 = 64;
const CAPTURE_FORMAT: vk::Format = vk::Format::R8G8B8A8_SRGB;

#[derive(Clone, Copy)]
pub struct FrameParameters {
    pub scale_factor: f32,
    pub frame_time_s: f64,
    pub pointer_px: [f32; 2],
    pub clear_color: [f32; 4],
}

impl Default for FrameParameters {
    fn default() -> Self {
        Self { scale_factor: 1.0, frame_time_s: 0.0, pointer_px: [0.0; 2], clear_color: [0.0; 4] }
    }
}

pub struct SubmittedFrame {
    pub frame_index: u64,
    pub encode: Duration,
    /// Indirect groups recorded by the CPU. GPU-visible command counts are in the feedback slot.
    pub draw_calls: u32,
    pub completion: Submission,
}

pub struct Readback {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub feedback: GpuFrameFeedback,
    pub world_spatial: Vec<WorldSpatial>,
    pub prefix_offsets: Vec<Vec<f32>>,
    pub paragraph_heights: Vec<f32>,
}

pub struct WindowGpuState {
    context: Arc<GpuContext>,
    scene: SceneBuffers,
    commands: Commands,
    depth: Option<(vk::Extent2D, Image)>,
    last_submission: Option<Submission>,
    frame: u64,
    viewport: Option<([u32; 2], f32)>,
    dirty_layout: bool,
}

struct Target<'a> {
    image: vk::Image,
    view: vk::ImageView,
    extent: vk::Extent2D,
    format: vk::Format,
    acquire: Option<(vk::Semaphore, vk::Semaphore)>,
    copy: Option<&'a Buffer>,
}

impl WindowGpuState {
    pub fn new(context: Arc<GpuContext>) -> Result<Self, VulkanError> {
        let scene = SceneBuffers::new(&context)?;
        let commands = Commands::new(&context.device)?;
        Ok(Self { context, scene, commands, depth: None, last_submission: None, frame: 0, viewport: None, dirty_layout: false })
    }

    pub fn ready_for_frame(&self) -> bool {
        self.last_submission.as_ref().is_none_or(Submission::is_complete)
    }

    pub fn update_scene(&mut self, scene: &GpuScene) -> Result<(), VulkanError> {
        if !self.ready_for_frame() {
            return Err(VulkanError::Busy);
        }
        self.scene.update(&self.context, scene)?;
        self.dirty_layout = true;
        Ok(())
    }

    pub fn submit(&mut self, image: &mut AcquiredImage, parameters: FrameParameters) -> Result<SubmittedFrame, VulkanError> {
        if !Arc::ptr_eq(&self.context, image.context()) {
            return Err(VulkanError::Invalid("a Vulkan drawable belongs to another GPU context"));
        }
        let (raw, view, extent, format) = image.target();
        let target = Target { image: raw, view, extent, format, acquire: Some(image.sync()?), copy: None };
        let frame = self.encode(target, parameters)?;
        image.submitted(frame.completion.clone());
        Ok(frame)
    }

    pub fn completed_spatial(&self) -> Option<(u64, &[WorldSpatial], GpuFrameFeedback)> {
        let retired = self.context.completed().ok()?;
        let slot = self.scene.slots.iter().filter(|slot| slot.frame != 0 && retired >= slot.epoch).max_by_key(|slot| slot.frame)?;
        // SAFETY: The timeline has released this slot, and &self prevents submission from reusing it.
        unsafe { Some((slot.frame, slot.world.read(slot.count), slot.feedback.read::<GpuFrameFeedback>(1)[0])) }
    }

    /// Read the last finished list offsets without waiting for a newer dispatch.
    pub fn completed_prefix_offsets(&self, list: usize) -> Option<&[f32]> {
        self.scene.prefixes.read(list, self.context.completed().ok()?)
    }

    fn encode(&mut self, target: Target<'_>, parameters: FrameParameters) -> Result<SubmittedFrame, VulkanError> {
        if !self.ready_for_frame() {
            return Err(VulkanError::Busy);
        }
        if !parameters.scale_factor.is_finite() || parameters.scale_factor <= 0.0 || !parameters.frame_time_s.is_finite() {
            return Err(VulkanError::Invalid("the Vulkan frame scale and time must be valid"));
        }
        if self.scene.committed_scene.is_none() {
            return Err(VulkanError::Invalid("the Vulkan window has no resident scene"));
        }
        let raw = &self.context.device.raw;
        let pipelines = self.context.pipelines.draws(target.format)?;
        let extent = target.extent;
        if self.depth.as_ref().is_none_or(|(old, _)| *old != extent) {
            self.depth = Some((
                extent,
                Image::new(
                    &self.context.device,
                    extent,
                    DEPTH_FORMAT,
                    vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::TRANSIENT_ATTACHMENT,
                    vk::ImageAspectFlags::DEPTH,
                )?,
            ));
        }
        let depth = &self.depth.as_ref().unwrap().1;
        let frame_index = self.frame + 1;
        let slot_index = (frame_index & 1) as usize;
        let slot = &mut self.scene.slots[slot_index];
        let mut root = self.scene.params;
        let viewport = ([extent.width, extent.height], parameters.scale_factor);
        let reshape = self.viewport != Some(viewport) || self.dirty_layout;
        let selection_count = if reshape { root.selection_count } else { 0 };
        let grid_count = if reshape { root.code_grid_count } else { 0 };
        root.world_spatial_ptr = slot.world.address;
        root.frame_feedback_ptr = slot.feedback.address;
        root.frame_index = frame_index;
        root.frame_time_s = parameters.frame_time_s;
        root.scale_factor = parameters.scale_factor;
        root.pointer_px = parameters.pointer_px;
        root.viewport_px = [extent.width as f32, extent.height as f32];
        root.inv_viewport_px = root.viewport_px.map(f32::recip);
        let wrap_count = if reshape { root.dirty_paragraph_count } else { 0 };
        slot.feedback.write(&[GpuFrameFeedback::default()]);
        self.scene.root.write(&[root]);

        let started = Instant::now();
        let command = self.commands.begin()?;
        let layout = self.context.pipelines.layout;
        let address = SceneRootPush { scene_root_ptr: self.scene.root.address };
        let push_stages = vk::ShaderStageFlags::COMPUTE | vk::ShaderStageFlags::ALL_GRAPHICS;
        // SAFETY: The encoder owns the command buffer. Scene storage remains live through the submitted epoch.
        unsafe {
            raw.cmd_push_constants(command, layout, push_stages, 0, bytemuck::bytes_of(&address));
            barrier(
                raw,
                command,
                (vk::PipelineStageFlags2::ALL_COMMANDS, vk::AccessFlags2::MEMORY_WRITE),
                (vk::PipelineStageFlags2::COMPUTE_SHADER, vk::AccessFlags2::SHADER_STORAGE_READ | vk::AccessFlags2::SHADER_STORAGE_WRITE),
            );
            raw.cmd_bind_pipeline(command, vk::PipelineBindPoint::COMPUTE, self.context.pipelines.stages);
            let dispatch = |count, y, op| {
                if count > 0 {
                    raw.cmd_dispatch_base(command, 0, y, op, count, 1, 1);
                    compute_barrier(raw, command);
                }
            };
            let spatial_groups = root.spatial_node_count.max(1).div_ceil(WORKGROUP_SIZE);
            dispatch(root.active_track_count.div_ceil(WORKGROUP_SIZE), 0, 0);
            for level in 0..=root.max_spatial_depth {
                dispatch(spatial_groups, level, 1);
            }
            if root.anchor_count != 0 {
                dispatch(root.anchor_count.div_ceil(WORKGROUP_SIZE), 0, 2);
                for level in 0..=root.max_spatial_depth {
                    dispatch(spatial_groups, level, 3);
                }
            }
            dispatch(root.scrollbar_count.div_ceil(WORKGROUP_SIZE), 0, 4);
            dispatch(wrap_count.div_ceil(WORKGROUP_SIZE), 0, 5);
            if root.active_track_count != 0 {
                dispatch(root.dirty_paragraph_count.div_ceil(WORKGROUP_SIZE), 0, 8);
            }
            if grid_count > 0 && self.scene.cells > 0 {
                raw.cmd_dispatch_base(command, 0, 0, 6, self.scene.cells.div_ceil(WORKGROUP_SIZE), grid_count, 1);
                compute_barrier(raw, command);
            }
            dispatch(selection_count.div_ceil(WORKGROUP_SIZE), 0, 7);
            if let Some(blocks) = self.scene.prefixes.pending() {
                raw.cmd_bind_pipeline(command, vk::PipelineBindPoint::COMPUTE, self.context.pipelines.prefix);
                for (mode, groups) in [blocks, 1, blocks].into_iter().enumerate() {
                    if groups > 0 {
                        raw.cmd_dispatch_base(command, 0, 0, mode as u32, groups, root.prefix_list_count, 1);
                        compute_barrier(raw, command);
                    }
                }
            }
            raw.cmd_bind_pipeline(command, vk::PipelineBindPoint::COMPUTE, self.context.pipelines.cull);
            dispatch(root.page_order_count, 0, 0);
            dispatch(1, 0, 1);
            dispatch(root.page_order_count, 0, 2);
            if root.flags & SCENE_PICKING != 0 {
                dispatch(1, 0, 3);
            }
            barrier(
                raw,
                command,
                (vk::PipelineStageFlags2::COMPUTE_SHADER, vk::AccessFlags2::SHADER_STORAGE_WRITE),
                (
                    vk::PipelineStageFlags2::DRAW_INDIRECT | vk::PipelineStageFlags2::VERTEX_SHADER | vk::PipelineStageFlags2::HOST,
                    vk::AccessFlags2::INDIRECT_COMMAND_READ | vk::AccessFlags2::SHADER_STORAGE_READ | vk::AccessFlags2::HOST_READ,
                ),
            );
            draw(
                raw,
                command,
                &target,
                depth,
                pipelines,
                layout,
                self.scene.descriptors.set,
                self.scene.opaque.raw,
                root.page_order_count,
                parameters.clear_color,
            );
        }
        self.commands.end()?;
        let completion = self.context.submit(command, target.acquire)?;
        self.frame = frame_index;
        self.last_submission = Some(completion.clone());
        self.scene.prefixes.submitted(completion.epoch());
        slot.frame = frame_index;
        slot.epoch = completion.epoch();
        slot.count = root.spatial_node_count.max(1) as usize;
        self.viewport = Some(viewport);
        self.dirty_layout = false;
        Ok(SubmittedFrame { frame_index, encode: started.elapsed(), draw_calls: 3, completion })
    }
}

impl Drop for WindowGpuState {
    fn drop(&mut self) {
        if let Some(last) = &self.last_submission {
            let _ = last.wait();
        }
    }
}

unsafe fn barrier(
    device: &ash::Device,
    command: vk::CommandBuffer,
    source: (vk::PipelineStageFlags2, vk::AccessFlags2),
    target: (vk::PipelineStageFlags2, vk::AccessFlags2),
) {
    let memory = [vk::MemoryBarrier2::default()
        .src_stage_mask(source.0)
        .src_access_mask(source.1)
        .dst_stage_mask(target.0)
        .dst_access_mask(target.1)];
    // SAFETY: The caller owns a recording command and supplies valid stage/access pairs.
    unsafe { device.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().memory_barriers(&memory)) };
}

unsafe fn compute_barrier(device: &ash::Device, command: vk::CommandBuffer) {
    // SAFETY: The input and output dependency is confined to compute shader storage accesses.
    unsafe {
        barrier(
            device,
            command,
            (vk::PipelineStageFlags2::COMPUTE_SHADER, vk::AccessFlags2::SHADER_STORAGE_WRITE),
            (vk::PipelineStageFlags2::COMPUTE_SHADER, vk::AccessFlags2::SHADER_STORAGE_READ | vk::AccessFlags2::SHADER_STORAGE_WRITE),
        )
    };
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw(
    device: &ash::Device,
    command: vk::CommandBuffer,
    target: &Target<'_>,
    depth: &Image,
    pipelines: [vk::Pipeline; 3],
    layout: vk::PipelineLayout,
    bindless: vk::DescriptorSet,
    indirect: vk::Buffer,
    pages: u32,
    clear_color: [f32; 4],
) {
    let color_aspect = vk::ImageAspectFlags::COLOR;
    let color = (
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
        vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
    );
    let start = (vk::ImageLayout::UNDEFINED, vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT, vk::AccessFlags2::NONE);
    let transitions = [
        memory::image_barrier(target.image, color_aspect, start, color),
        memory::image_barrier(
            depth.raw,
            vk::ImageAspectFlags::DEPTH,
            (vk::ImageLayout::UNDEFINED, vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS, vk::AccessFlags2::NONE),
            (
                vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL,
                vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
                vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
            ),
        ),
    ];
    let region = vk::Rect2D { offset: vk::Offset2D::default(), extent: target.extent };
    let colors = [vk::RenderingAttachmentInfo::default()
        .image_view(target.view)
        .image_layout(color.0)
        .load_op(vk::AttachmentLoadOp::CLEAR)
        .store_op(vk::AttachmentStoreOp::STORE)
        .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: clear_color } })];
    let depth_info = vk::RenderingAttachmentInfo::default()
        .image_view(depth.view)
        .image_layout(vk::ImageLayout::DEPTH_ATTACHMENT_OPTIMAL)
        .load_op(vk::AttachmentLoadOp::CLEAR)
        .store_op(vk::AttachmentStoreOp::DONT_CARE)
        .clear_value(vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 1.0, stencil: 0 } });
    let render_area =
        vk::RenderingInfo::default().render_area(region).layer_count(1).color_attachments(&colors).depth_attachment(&depth_info);
    let viewport = vk::Viewport::default().width(target.extent.width as f32).height(target.extent.height as f32).max_depth(1.0);
    // SAFETY: The target and depth extents agree, and all resources stay alive for the recording and submit.
    unsafe {
        device.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&transitions));
        device.cmd_begin_rendering(command, &render_area);
        device.cmd_set_viewport(command, 0, &[viewport]);
        device.cmd_set_scissor(command, 0, &[region]);
        device.cmd_bind_descriptor_sets(command, vk::PipelineBindPoint::GRAPHICS, layout, 0, &[bindless], &[]);
        let offset = indirect_words(pages) as u64 * 4;
        for (mode, pipeline) in pipelines.into_iter().enumerate() {
            let at = offset + mode as u64 * 20;
            device.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, pipeline);
            device.cmd_draw_indirect_count(command, indirect, at, indirect, at + 16, 1, 16);
        }
        device.cmd_end_rendering(command);
        if let Some(copy) = target.copy {
            let transfer = (vk::ImageLayout::TRANSFER_SRC_OPTIMAL, vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_READ);
            let transitions = [memory::image_barrier(target.image, color_aspect, color, transfer)];
            device.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&transitions));
            let area = vk::Extent3D { width: target.extent.width, height: target.extent.height, depth: 1 };
            device.cmd_copy_image_to_buffer(
                command,
                target.image,
                transfer.0,
                copy.raw,
                &[vk::BufferImageCopy::default().image_subresource(memory::layers(color_aspect)).image_extent(area)],
            );
            barrier(
                device,
                command,
                (vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_WRITE),
                (vk::PipelineStageFlags2::HOST, vk::AccessFlags2::HOST_READ),
            );
        } else {
            let present = (vk::ImageLayout::PRESENT_SRC_KHR, vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE);
            let transitions = [memory::image_barrier(target.image, color_aspect, color, present)];
            device.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&transitions));
        }
    }
}

pub fn capture(context: Arc<GpuContext>, scene: &GpuScene, width: u32, height: u32, scale: f32) -> Result<Readback, VulkanError> {
    capture_frame(context, scene, width, height, FrameParameters { scale_factor: scale, ..FrameParameters::default() })
}

pub fn capture_frame(
    context: Arc<GpuContext>,
    scene: &GpuScene,
    width: u32,
    height: u32,
    parameters: FrameParameters,
) -> Result<Readback, VulkanError> {
    let max = context.device.limits.max_image_dimension2_d;
    if width == 0 || height == 0 || width > max || height > max {
        return Err(VulkanError::Invalid("the Vulkan capture extent is outside the device limit"));
    }
    let bytes = octara_render::pixels::count(width, height)
        .and_then(|n| n.checked_mul(4))
        .ok_or(VulkanError::Invalid("the Vulkan capture byte size overflows"))?;
    let extent = vk::Extent2D { width, height };
    let image = Image::new(
        &context.device,
        extent,
        CAPTURE_FORMAT,
        vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
        vk::ImageAspectFlags::COLOR,
    )?;
    let buffer = Buffer::new(&context.device, bytes as u64, vk::BufferUsageFlags::TRANSFER_DST, true)?;
    let mut window = WindowGpuState::new(context)?;
    window.update_scene(scene)?;
    let result = window.encode(
        Target { image: image.raw, view: image.view, extent, format: CAPTURE_FORMAT, acquire: None, copy: Some(&buffer) },
        parameters,
    )?;
    result.completion.wait()?;
    // SAFETY: The timeline confirms completion of the image-to-buffer copy.
    let mut rgba = unsafe { buffer.read::<u8>(bytes) }.to_vec();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let alpha = pixel[3];
        if alpha == 0 {
            pixel[..3].fill(0);
        } else if alpha != 255 {
            for component in &mut pixel[..3] {
                let value = f32::from(*component) / 255.0;
                let linear = if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) };
                let straight = (linear * 255.0 / f32::from(alpha)).min(1.0);
                let srgb = if straight <= 0.0031308 { straight * 12.92 } else { 1.055 * straight.powf(1.0 / 2.4) - 0.055 };
                *component = (srgb * 255.0).round() as u8;
            }
        }
    }
    let (_, spatial, feedback) = window.completed_spatial().ok_or(VulkanError::Invalid("the Vulkan capture has no completed feedback"))?;
    let prefix_offsets = (0..scene.prefix_lists.len()).filter_map(|i| window.completed_prefix_offsets(i).map(<[f32]>::to_vec)).collect();
    // SAFETY: Completion above covers the paragraph writes as well as the pixel copy.
    let paragraph_heights = unsafe { window.scene.paragraph_heights() };
    Ok(Readback { width, height, rgba, feedback, world_spatial: spatial.to_vec(), prefix_offsets, paragraph_heights })
}

#[cfg(test)]
mod tests;
