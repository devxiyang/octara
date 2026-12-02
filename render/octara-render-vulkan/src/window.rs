use crate::{
    AcquiredImage, GpuContext, Submission, VulkanError,
    context::Commands,
    extensions::{DrawCheckpoints, Stage, WindowExtensions},
    glyphs::record_atlas,
    memory::{self, Buffer, Image},
    pipelines::{DEPTH_FORMAT, pipeline_stages},
    scene::{SceneBuffers, indirect_words},
};
pub(crate) mod backdrop;
mod capture;
mod glyph_pressure;
pub use capture::{capture, capture_frame};

use ash::vk;
use octara_render::{
    GpuScene,
    abi::{GpuFrameFeedback, SCENE_PICKING, SCENE_PROFILER_ACTIVE, SEGMENT_BYTES, SceneRootPush, WorldSpatial},
    curves::GlyphBatchRequest,
    extensions::{ComputePhase, GpuBufferHandle, GpuComputeExtension, GpuProfilerHook, ResidencyStats},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const WORKGROUP_SIZE: u32 = 64;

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
    backdrop: Option<backdrop::BackdropFrame>,
    last_submission: Option<Submission>,
    frame: u64,
    viewport: Option<([u32; 2], f32)>,
    dirty_layout: bool,
    extensions: WindowExtensions,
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
        Ok(Self {
            context,
            scene,
            commands,
            depth: None,
            backdrop: None,
            last_submission: None,
            frame: 0,
            viewport: None,
            dirty_layout: false,
            extensions: WindowExtensions::default(),
        })
    }

    pub fn ready_for_frame(&self) -> bool {
        let ready = self.last_submission.as_ref().is_none_or(Submission::is_complete);
        if ready && let Some(profiler) = &self.extensions.profiler {
            profiler.complete();
        }
        ready
    }

    /// Resolves a resident bindless image in the current window descriptor set.
    pub fn bindless_texture(&self, index: usize) -> Option<octara_render::extensions::BindlessTextureHandle> {
        (index < self.scene.descriptors.texture_slots() as usize).then_some(octara_render::extensions::BindlessTextureHandle(index as u32))
    }

    /// Runs an extension on this window at its declared compute phase.
    pub fn add_compute_extension(&mut self, extension: Box<dyn GpuComputeExtension>) {
        self.extensions.add_compute(extension);
    }

    /// Attaches a profiler that observes retired hardware timestamp queries.
    pub fn set_gpu_profiler(&mut self, hook: Option<Box<dyn GpuProfilerHook>>) -> Result<(), VulkanError> {
        if !self.ready_for_frame() {
            return Err(VulkanError::Busy);
        }
        self.extensions.set_profiler(&self.context.device, hook)
    }

    /// Allocates a persistently mapped storage buffer for extension dispatches.
    pub fn create_gpu_buffer(&mut self, bytes: &[u8]) -> Result<GpuBufferHandle, VulkanError> {
        if !self.ready_for_frame() {
            return Err(VulkanError::Busy);
        }
        self.extensions.create_buffer(&self.context.device, bytes)
    }

    /// Borrows the buffer only after the last GPU submission has retired.
    pub fn completed_gpu_buffer(&self, handle: GpuBufferHandle) -> Option<&[u8]> {
        if !self.ready_for_frame() {
            return None;
        }
        self.extensions.buffer_bytes(handle)
    }

    /// Releases a buffer after the last GPU submission has retired.
    pub fn release_gpu_buffer(&mut self, handle: GpuBufferHandle) -> Result<(), VulkanError> {
        if !self.ready_for_frame() {
            return Err(VulkanError::Busy);
        }
        self.extensions.release_buffer(handle)
    }

    pub fn update_scene(&mut self, scene: &GpuScene) -> Result<(), VulkanError> {
        if !self.ready_for_frame() {
            return Err(VulkanError::Busy);
        }
        self.extensions.update(&self.context, scene)?;
        self.scene.update(&self.context, scene)?;
        self.dirty_layout = true;
        Ok(())
    }

    /// Returns a pure outline preparation job for unresolved glyphs in changed pages.
    pub fn missing_glyphs(&self, scene: &GpuScene) -> Option<GlyphBatchRequest> {
        self.scene.glyphs.missing_glyphs(&self.context, scene)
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
        if self.extensions.profiler.is_some() {
            self.ready_for_frame();
        }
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
        self.scene.glyphs.refresh_after_pressure(&self.context)?;
        let raw = &self.context.device.raw;

        let extent = target.extent;
        let draw_records = &self.extensions.draws.records;
        let has_backdrop = draw_records.iter().any(|record| record.kind == octara_render::abi::PrimKind::BackdropEffect as u32);
        let resolve = if has_backdrop {
            let refs = || draw_records.iter().map(|record| record.reference);
            if self.backdrop.as_ref().is_none_or(|frame| !frame.matches(extent, draw_records)) {
                let references = refs().collect::<Vec<_>>();
                self.backdrop = Some(backdrop::BackdropFrame::new(&self.context, extent, &references)?);
            }
            Some(self.context.backdrop.resolve(target.format)?)
        } else {
            self.backdrop = None;
            None
        };
        let working_format = if has_backdrop { backdrop::LINEAR_COLOR } else { target.format };
        let pipelines = self.context.pipelines.draws(working_format)?;
        self.extensions.draws.prepare_pipelines(&self.context, working_format)?;
        self.extensions.reset_dispatches()?;
        let profiled = self.extensions.profiler.is_some();
        if !has_backdrop && self.depth.as_ref().is_none_or(|(old, _)| *old != extent) {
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
        root.extension_parameters_ptr = self.extensions.parameter_address();
        if profiled {
            root.flags |= SCENE_PROFILER_ACTIVE;
        }
        root.viewport_px = [extent.width as f32, extent.height as f32];
        root.inv_viewport_px = root.viewport_px.map(f32::recip);
        let wrap_count = if reshape { root.dirty_paragraph_count } else { 0 };
        slot.feedback.write(&[GpuFrameFeedback::default()]);
        self.scene.root.write(&[root]);

        let started = Instant::now();
        let command = self.commands.begin()?;
        let layout = self.context.pipelines.layout;
        let address = SceneRootPush { scene_root_ptr: self.scene.root.address };
        let push_stages = pipeline_stages(&self.context.device);
        if let Some(profiler) = &self.extensions.profiler {
            profiler.begin_frame(command);
            profiler.sample(command, Stage::Motion, false);
        }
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
            if let Some(profiler) = &self.extensions.profiler {
                profiler.sample(command, Stage::Motion, true);
                profiler.sample(command, Stage::Expand, false);
            }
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
            if self.scene.glyphs.has_glyphs {
                raw.cmd_fill_buffer(command, self.scene.glyphs.request_count_buffer(), 0, 4, 0);
                barrier(
                    raw,
                    command,
                    (vk::PipelineStageFlags2::CLEAR, vk::AccessFlags2::TRANSFER_WRITE),
                    (
                        vk::PipelineStageFlags2::COMPUTE_SHADER,
                        vk::AccessFlags2::SHADER_STORAGE_READ | vk::AccessFlags2::SHADER_STORAGE_WRITE,
                    ),
                );
            }
            if self.extensions.has_compute(ComputePhase::PreCull) {
                self.extensions.run_compute(&self.context, command, &root, address.scene_root_ptr, ComputePhase::PreCull)?;
                raw.cmd_push_constants(command, layout, push_stages, 0, bytemuck::bytes_of(&address));
            }
            if let Some(profiler) = &self.extensions.profiler {
                profiler.sample(command, Stage::Expand, true);
                profiler.sample(command, Stage::Cull, false);
            }
            raw.cmd_bind_pipeline(command, vk::PipelineBindPoint::COMPUTE, self.context.pipelines.cull);
            dispatch(root.page_order_count, 0, 0);
            dispatch(1, 0, 1);
            dispatch(root.page_order_count, 0, 2);
            if root.flags & SCENE_PICKING != 0 {
                dispatch(1, 0, 3);
            }
            self.extensions.draws.prepare_gpu(&self.context, command, &address);
            if let Some(profiler) = &self.extensions.profiler {
                profiler.sample(command, Stage::Cull, true);
                profiler.sample(command, Stage::Prepare, false);
            }
            if self.scene.glyphs.has_glyphs {
                if !self.extensions.draws.records.is_empty() {
                    raw.cmd_push_constants(command, layout, push_stages, 0, bytemuck::bytes_of(&address));
                }
                record_atlas(&self.context, &self.scene.glyphs, command);
            }
            if self.extensions.has_compute(ComputePhase::PreRender) {
                self.extensions.run_compute(&self.context, command, &root, address.scene_root_ptr, ComputePhase::PreRender)?;
            }
            if self.extensions.has_compute(ComputePhase::PreRender) || !self.extensions.draws.records.is_empty() {
                raw.cmd_push_constants(command, layout, push_stages, 0, bytemuck::bytes_of(&address));
            }
            if let Some(profiler) = &self.extensions.profiler {
                profiler.sample(command, Stage::Prepare, true);
                profiler.sample(command, Stage::Render, false);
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

            if let Some((effects, resolve)) = self.backdrop.as_ref().zip(resolve) {
                effects.record(
                    &self.context,
                    command,
                    &target,
                    address.scene_root_ptr,
                    pipelines,
                    resolve,
                    &[self.scene.descriptors.set, self.scene.glyphs.set],
                    &self.extensions.draws,
                    parameters.clear_color,
                );
            } else {
                draw(
                    &self.context,
                    command,
                    &target,
                    &self.depth.as_ref().unwrap().1,
                    pipelines,
                    layout,
                    self.scene.descriptors.set,
                    self.scene.glyphs.set,
                    self.scene.opaque.raw,
                    root.page_order_count,
                    parameters.clear_color,
                    &self.extensions.draws,
                );
            }
            finish_target(raw, command, &target);
            if let Some(profiler) = &self.extensions.profiler {
                profiler.sample(command, Stage::Render, true);
            }
        }
        self.commands.end()?;
        let completion = self.context.submit_with(command, target.acquire, |epoch| {
            let retired = if self.scene.glyphs.has_glyphs { self.context.completed()? } else { 0 };
            self.scene.glyphs.submit_epochs(epoch, retired);
            Ok(())
        })?;
        if let Some(profiler) = &self.extensions.profiler {
            let slab = self.extensions.slab();
            profiler.submitted(
                frame_index,
                slab,
                ResidencyStats {
                    window_bytes: u64::from(slab.segments) * 2 * SEGMENT_BYTES as u64 + self.scene.root.size + self.scene.opaque.size,
                    context_bytes: self.context.assets.lock().expect("Vulkan assets").allocated_bytes(),
                    texture_slots: self.scene.descriptors.texture_slots(),
                },
            );
        }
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
    context: &GpuContext,
    command: vk::CommandBuffer,
    target: &Target<'_>,
    depth: &Image,
    pipelines: [vk::Pipeline; 3],
    layout: vk::PipelineLayout,
    bindless: vk::DescriptorSet,
    glyph_atlas: vk::DescriptorSet,
    indirect: vk::Buffer,
    pages: u32,
    clear_color: [f32; 4],
    extensions: &DrawCheckpoints,
) {
    let device = &context.device.raw;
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
        device.cmd_bind_descriptor_sets(command, vk::PipelineBindPoint::GRAPHICS, layout, 0, &[bindless, glyph_atlas], &[]);
        let offset = indirect_words(pages) as u64 * 4;
        for (mode, pipeline) in pipelines.into_iter().enumerate() {
            if mode == 2 && !extensions.records.is_empty() {
                for (index, record) in extensions.records.iter().enumerate() {
                    extensions.draw_alpha(device, command, pipeline, index);
                    if record.kind != octara_render::abi::PrimKind::BackdropEffect as u32 {
                        extensions.draw_extension(context, command, index);
                    }
                }
                extensions.draw_alpha(device, command, pipeline, extensions.records.len());
            } else {
                let at = offset + mode as u64 * 20;
                device.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, pipeline);
                device.cmd_draw_indirect_count(command, indirect, at, indirect, at + 16, 1, 16);
            }
        }
        device.cmd_end_rendering(command);
    }
}

unsafe fn finish_target(device: &ash::Device, command: vk::CommandBuffer, target: &Target<'_>) {
    let color_aspect = vk::ImageAspectFlags::COLOR;
    let color = (
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
        vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
    );
    // SAFETY: The destination is still in attachment layout and owned by the recording command.
    unsafe {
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

#[cfg(test)]
mod tests;
