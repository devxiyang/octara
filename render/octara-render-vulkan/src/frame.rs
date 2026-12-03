//! Ordered graphics rendering from the shared typed frame streams.

mod assets;
mod atlas;
mod capture;
mod commands;
mod custom_pass;
mod effects;
mod graphics;
mod mapped;
mod textures;

pub(crate) use assets::PhysicalAssets;
pub use capture::VulkanFrameCapture;
pub use custom_pass::{VulkanCustomPass, VulkanCustomPassContext};
pub(crate) use mapped::MappedFramePool;
pub use mapped::{MappedVulkanFrame, MappedVulkanFrameWriter};

use crate::{
    GpuContext, Submission, VulkanError,
    context::Commands,
    memory::{self, Buffer},
};
use ash::vk;
use bytemuck::{Pod, Zeroable};
use commands::{AssetRef, CurveRef, FrameCommands};
use octara_core::model::memory::MemoryPressure;
use octara_render::frame::{
    abi::{CurveSpaceId, DrawKind, FrameHeader, FrameStream},
    assets::FrameAssets,
    ops::PassOp,
    view::FrameView,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const COLOR: vk::ImageAspectFlags = vk::ImageAspectFlags::COLOR;

#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
pub(super) struct FramePush {
    header: u64,
    curves: u64,
    media: u64,
    target_origin_px: [f32; 2],
    target_extent_px: [f32; 2],
    curve_count: u32,
    atlas_base: u32,
    cell: [u32; 4],
    outline: [u32; 4],
    outline_bounds: [f32; 4],
    adjustments: [f32; 4],
    details: [f32; 4],
}

const _: () = assert!(size_of::<FrameHeader>() == 112);

pub(crate) struct RenderTarget<'a> {
    pub(crate) image: vk::Image,
    pub(crate) view: vk::ImageView,
    pub(crate) extent: vk::Extent2D,
    pub(crate) format: vk::Format,
    pub(crate) present: Option<(vk::Semaphore, vk::Semaphore)>,
    pub(crate) copy: Option<&'a Buffer>,
}

pub(crate) struct SubmittedFrame {
    pub(crate) submission: Submission,
    pub(crate) index: u64,
    pub(crate) encode: Duration,
    pub(crate) draws: u32,
    pub(crate) render_passes: u32,
    pub(crate) upload_bytes: u64,
}

pub(crate) enum FrameSource<'a> {
    Staged(FrameView<'a>),
    Mapped(MappedVulkanFrame),
}

impl FrameSource<'_> {
    fn commands(&self) -> FrameCommands<'_> {
        match self {
            Self::Staged(frame) => (*frame).into(),
            Self::Mapped(frame) => frame.commands(),
        }
    }
}

struct FrameSlot {
    commands: Commands,
    staging: Option<Buffer>,
    device_frame: Option<Buffer>,
    mapped_frame: Option<MappedVulkanFrame>,
    active: Option<Submission>,
    resources: assets::SlotResources,
    submitted_assets: Option<FrameAssets>,
}

pub(crate) struct FrameRenderer {
    context: Arc<GpuContext>,
    slot: FrameSlot,
    graphics: graphics::Graphics,
    atlas: Option<atlas::AtlasPipeline>,
    effects: effects::Effects,
    index: u64,
    trim_pending: bool,
}

impl FrameRenderer {
    pub(crate) fn new(context: Arc<GpuContext>) -> Result<Self, VulkanError> {
        if !context.supports_frames() {
            return Err(VulkanError::Invalid("the Vulkan frame renderer requires a frame context"));
        }
        let commands = Commands::new(&context.device)?;
        let graphics = graphics::Graphics::new(context.device.clone(), context.frame_capabilities().sampled_images)?;
        let slot = FrameSlot {
            commands,
            staging: None,
            device_frame: None,
            mapped_frame: None,
            active: None,
            resources: assets::SlotResources::default(),
            submitted_assets: None,
        };
        Ok(Self { context, slot, graphics, atlas: None, effects: effects::Effects::default(), index: 0, trim_pending: false })
    }

    pub(crate) fn set_memory_pressure(&mut self, pressure: MemoryPressure) {
        self.trim_pending = pressure == MemoryPressure::Critical;
        let _ = self.retire_completed();
    }

    pub(crate) fn retire_completed(&mut self) -> Result<bool, VulkanError> {
        if let Some(active) = &self.slot.active {
            if !active.completion_status()? {
                return Ok(false);
            }
            self.slot.active = None;
            self.slot.mapped_frame = None;
            self.slot.resources.retire();
            self.slot.submitted_assets = None;
        }
        if self.trim_pending {
            self.slot.resources = assets::SlotResources::default();
            self.slot.staging = None;
            self.slot.device_frame = None;
            self.effects = effects::Effects::default();
            self.trim_pending = false;
        }
        Ok(true)
    }

    pub(crate) fn submit(
        &mut self,
        target: &RenderTarget<'_>,
        source: FrameSource<'_>,
        assets: &FrameAssets,
        clear: [f32; 4],
    ) -> Result<SubmittedFrame, VulkanError> {
        if !self.retire_completed()? {
            return Err(VulkanError::Busy);
        }
        let staged = match &source {
            FrameSource::Staged(frame) => {
                frame.validate().map_err(|_| VulkanError::Invalid("invalid Vulkan frame view"))?;
                Some(*frame)
            }
            FrameSource::Mapped(frame) => {
                if !frame.belongs_to(&self.context.device, assets.device_generation()) {
                    return Err(VulkanError::Invalid("the mapped Vulkan frame belongs to a different device generation"));
                }
                None
            }
        };
        let frame = source.commands();
        let has_cutout = validate_assets(frame, assets)?;
        let ordered =
            frame.pass_ops.iter().any(|op| !matches!(op, PassOp::DrawSpan(_))) || has_cutout || effects::has_deep_clips(frame.clip_nodes);
        let plan =
            ordered.then(|| effects::Plan::new(frame, assets, target, clear, self.context.frame_capabilities(), has_cutout)).transpose()?;

        let started = Instant::now();
        let frame_used = staged.map_or(0, wire_size);
        let policy = self.context.current_frame_assets();
        let mut physical = self.context.physical_frames.lock().expect("Vulkan physical frame assets");
        physical.trim(policy.as_ref());
        let mut pending_uploads = assets::PendingUploads::new(frame_used);
        let binding = self.slot.resources.prepare(&self.context, &mut physical, assets, &mut pending_uploads)?;
        if let Some(plan) = &plan {
            self.effects.prepare(
                &self.context.device,
                plan,
                &mut self.slot.resources.sampled,
                self.context.frame_capabilities().sampled_images,
            )?;
        }
        let work = self.slot.resources.raster_work(frame.raster_jobs)?;
        if !work.is_empty() && self.atlas.is_none() {
            self.atlas = Some(atlas::AtlasPipeline::new(self.context.device.clone(), self.graphics.layout)?);
        }
        self.graphics.textures.update(&self.slot.resources.sampled);
        let used = pending_uploads.used();
        if used != 0 && self.slot.staging.as_ref().is_none_or(|staging| staging.size < used as u64) {
            let capacity = (used as u64).next_power_of_two().max(self.context.device.limits.non_coherent_atom_size);
            self.slot.staging = Some(Buffer::frame_staging(&self.context.device, capacity, vk::BufferUsageFlags::TRANSFER_SRC)?);
        }
        let frame_address = match &source {
            FrameSource::Staged(_) => {
                if self.slot.device_frame.as_ref().is_none_or(|buffer| buffer.size < frame_used as u64) {
                    self.slot.device_frame = Some(Buffer::new(
                        &self.context.device,
                        (frame_used as u64).next_power_of_two(),
                        vk::BufferUsageFlags::TRANSFER_DST | vk::BufferUsageFlags::STORAGE_BUFFER,
                        false,
                    )?);
                }
                self.slot.device_frame.as_ref().expect("the staging destination exists").address
            }
            FrameSource::Mapped(frame) => frame.address(),
        };
        if let Some(staging) = self.slot.staging.as_mut().filter(|_| used != 0) {
            if let Some(frame) = staged {
                stage_frame(staging, frame);
            }
            pending_uploads.stage(staging);
            staging.flush(0, used)?;
        }
        let command = self.slot.commands.begin()?;
        let raw = &self.context.device.raw;
        let push = FramePush {
            header: frame_address,
            curves: binding.curves,
            media: binding.media,
            target_extent_px: [target.extent.width as f32, target.extent.height as f32],
            curve_count: binding.curve_count,
            atlas_base: binding.atlas_base,
            cell: [0, 0, 0, octara_render::frame::abi::CLIP_ROOT],
            ..FramePush::default()
        };
        let (source_stage, source_access) = if staged.is_some() {
            (vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_WRITE)
        } else {
            (vk::PipelineStageFlags2::HOST | vk::PipelineStageFlags2::COPY, vk::AccessFlags2::HOST_WRITE | vk::AccessFlags2::TRANSFER_WRITE)
        };
        let transfer = [vk::MemoryBarrier2::default()
            .src_stage_mask(source_stage)
            .src_access_mask(source_access)
            .dst_stage_mask(vk::PipelineStageFlags2::VERTEX_SHADER | vk::PipelineStageFlags2::FRAGMENT_SHADER)
            .dst_access_mask(vk::AccessFlags2::SHADER_STORAGE_READ)];
        let region = vk::Rect2D::default().extent(target.extent);
        let viewport = vk::Viewport::default().width(push.target_extent_px[0]).height(push.target_extent_px[1]).max_depth(1.0);
        let raster_color = effects::RASTER_COLOR;
        let color = [vk::RenderingAttachmentInfo::default()
            .image_view(target.view)
            .image_layout(raster_color.0)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: clear } })];
        let attachments = vk::RenderingInfo::default().render_area(region).layer_count(1).color_attachments(&color);
        let start = (vk::ImageLayout::UNDEFINED, vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE);
        let start_barrier = [memory::image_barrier(target.image, COLOR, start, raster_color)];
        // SAFETY: The slot owns the command buffer and upload buffers until submission completion.
        unsafe {
            if let Some(staging) = self.slot.staging.as_ref().filter(|_| used != 0) {
                if staged.is_some() {
                    let device_frame = self.slot.device_frame.as_ref().expect("the staging destination exists");
                    raw.cmd_copy_buffer(command, staging.raw, device_frame.raw, &[vk::BufferCopy::default().size(frame_used as u64)]);
                }
                pending_uploads.record(raw, command, staging);
            }
            raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().memory_barriers(&transfer));
            if let Some(atlas) = &self.atlas {
                atlas.record(command, self.graphics.layout, &work, push);
            }
        }
        let stats = if let Some(plan) = &plan {
            self.effects.record(&self.context.device, command, &mut self.graphics, target, plan, push)?
        } else {
            let pipeline = self.graphics.for_format(target.format)?;
            let mut stats = effects::Stats { draws: 0, passes: 1 };
            // SAFETY: The slot's referenced images and buffers outlive rendering and submission.
            unsafe {
                raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&start_barrier));
                raw.cmd_begin_rendering(command, &attachments);
                raw.cmd_set_viewport(command, 0, &[viewport]);
                raw.cmd_set_scissor(command, 0, &[region]);
                raw.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, pipeline);
                self.graphics.textures.bind(command, self.graphics.layout);
                raw.cmd_push_constants(command, self.graphics.layout, graphics::GRAPHICS_STAGES, 0, bytemuck::bytes_of(&push));
                for op in frame.pass_ops {
                    if let PassOp::DrawSpan(range) = op
                        && !range.is_empty()
                    {
                        raw.cmd_draw(command, 6, range.end - range.start, 0, range.start);
                        stats.draws += 1;
                    }
                }
                raw.cmd_end_rendering(command);
            }
            stats
        };
        // SAFETY: Both render paths leave the final target in color-attachment layout.
        unsafe { finish_target(raw, command, target, raster_color) };
        self.slot.commands.end()?;
        let submission = self.context.submit(command, target.present)?;
        let render_passes = stats.passes + work.len() as u32;
        assets::SlotResources::mark_rastered(&work);
        pending_uploads.committed(&mut physical, &mut self.slot.resources);
        self.slot.active = Some(submission.clone());
        if let FrameSource::Mapped(frame) = source {
            self.slot.mapped_frame = Some(frame);
        }
        self.slot.submitted_assets = Some(assets.clone());
        self.index += 1;
        Ok(SubmittedFrame {
            submission,
            index: self.index,
            encode: started.elapsed(),
            draws: stats.draws,
            render_passes,
            upload_bytes: frame_used as u64,
        })
    }
}

fn wire_size(frame: FrameView<'_>) -> usize {
    size_of::<FrameHeader>()
        + FrameStream::ALL
            .into_iter()
            .map(|stream| frame.header.offsets[stream as usize] as usize + frame.stream_bytes(stream).len())
            .max()
            .unwrap_or(0)
}

fn stage_frame(staging: &mut Buffer, frame: FrameView<'_>) {
    staging.write_at(0, std::slice::from_ref(frame.header));
    for stream in FrameStream::ALL {
        let offset = size_of::<FrameHeader>() + frame.header.offsets[stream as usize] as usize;
        staging.write_at(offset, frame.stream_bytes(stream));
    }
}

fn validate_assets(frame: FrameCommands<'_>, assets: &FrameAssets) -> Result<bool, VulkanError> {
    let pages: Vec<_> = assets.atlas_pages().collect();
    let curve_is_bound = |draw: CurveRef| {
        draw.space == CurveSpaceId::TRANSIENT
            || assets
                .curve(draw.space)
                .is_some_and(|curve| u64::from(draw.first_band) + 2 * u64::from(draw.band_count) <= curve.curves.bands.len() as u64)
    };
    let mut needs_depth = false;
    for draw in frame.draws.iter() {
        needs_depth |= draw.kind == DrawKind::Cutout;
        match draw.asset {
            AssetRef::Curve(curve) if !curve_is_bound(curve) => return Err(VulkanError::Invalid("missing Vulkan curve binding")),
            AssetRef::Image(slot) if assets.image(slot).is_none() => {
                return Err(VulkanError::Invalid("missing Vulkan image binding"));
            }
            AssetRef::Atlas(page) if !pages.contains(&page) => {
                return Err(VulkanError::Invalid("missing Vulkan atlas page binding"));
            }
            _ => {}
        }
    }
    let side = octara_render::frame::assets::GlyphAtlasPolicy::page_size();
    if frame.raster_jobs.iter().any(|job| {
        let [x, y, w, h] = job.rect_px;
        !pages.contains(&job.atlas_page)
            || !curve_is_bound(job.outline.into())
            || w <= 2
            || h <= 2
            || u64::from(x) + u64::from(w) > u64::from(side)
            || u64::from(y) + u64::from(h) > u64::from(side)
    }) {
        return Err(VulkanError::Invalid("invalid Vulkan atlas raster job"));
    }
    Ok(needs_depth)
}

impl Drop for FrameRenderer {
    fn drop(&mut self) {
        if let Some(submission) = self.slot.active.take() {
            let _ = submission.wait();
        }
    }
}

unsafe fn finish_target(
    raw: &ash::Device,
    command: vk::CommandBuffer,
    target: &RenderTarget<'_>,
    raster_color: (vk::ImageLayout, vk::PipelineStageFlags2, vk::AccessFlags2),
) {
    if let Some(readback) = target.copy {
        let copy = (vk::ImageLayout::TRANSFER_SRC_OPTIMAL, vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_READ);
        let barriers = [memory::image_barrier(target.image, COLOR, raster_color, copy)];
        let region = [vk::BufferImageCopy::default().image_subresource(memory::layers(COLOR)).image_extent(vk::Extent3D {
            width: target.extent.width,
            height: target.extent.height,
            depth: 1,
        })];
        // SAFETY: The target was written by this command and the readback buffer fits the image.
        unsafe {
            raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&barriers));
            raw.cmd_copy_image_to_buffer(command, target.image, copy.0, readback.raw, &region);
        }
    } else if target.present.is_some() {
        let present = (vk::ImageLayout::PRESENT_SRC_KHR, vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE);
        let barriers = [memory::image_barrier(target.image, COLOR, raster_color, present)];
        // SAFETY: The target is a leased swapchain image with color writes earlier in the command.
        unsafe { raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&barriers)) };
    }
}
