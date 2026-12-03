//! Ordered graphics rendering from the shared typed frame streams.

mod assets;
mod atlas;
mod capture;
mod custom_pass;
mod effects;
mod graphics;
mod textures;

pub(crate) use assets::PhysicalAssets;
pub use capture::VulkanFrameCapture;
pub use custom_pass::{VulkanCustomPass, VulkanCustomPassContext};

use crate::{
    GpuContext, Submission, VulkanError,
    context::Commands,
    memory::{self, Buffer},
};
use ash::vk;
use bytemuck::{Pod, Zeroable};
use octara_core::model::memory::MemoryPressure;
use octara_render::frame::{
    abi::{CurveDraw, CurveSpaceId, DrawKind, DrawPayload, FrameHeader, FrameStream},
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

struct Upload {
    staging: Buffer,
    device: Buffer,
}

struct FrameSlot {
    commands: Commands,
    upload: Option<Upload>,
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
        let slot = FrameSlot { commands, upload: None, active: None, resources: assets::SlotResources::default(), submitted_assets: None };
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
            self.slot.resources.retire();
            self.slot.submitted_assets = None;
        }
        if self.trim_pending {
            self.slot.resources = assets::SlotResources::default();
            self.slot.upload = None;
            self.effects = effects::Effects::default();
            self.trim_pending = false;
        }
        Ok(true)
    }

    pub(crate) fn submit(
        &mut self,
        target: &RenderTarget<'_>,
        frame: FrameView<'_>,
        assets: &FrameAssets,
        clear: [f32; 4],
    ) -> Result<SubmittedFrame, VulkanError> {
        if !self.retire_completed()? {
            return Err(VulkanError::Busy);
        }
        frame.validate().map_err(|_| VulkanError::Invalid("invalid Vulkan frame view"))?;
        validate_assets(frame, assets)?;
        let ordered = frame.streams.pass_ops.iter().any(|op| !matches!(op, PassOp::DrawSpan(_)))
            || frame.streams.draws.iter().any(|draw| draw.kind() == Some(DrawKind::Cutout))
            || effects::has_deep_clips(frame.streams.clip_nodes);
        let plan = ordered.then(|| effects::Plan::new(frame, assets, target, clear, self.context.frame_capabilities())).transpose()?;

        let started = Instant::now();
        let frame_used = size_of::<FrameHeader>()
            + FrameStream::ALL
                .into_iter()
                .map(|stream| frame.header.offsets[stream as usize] as usize + frame.stream_bytes(stream).len())
                .max()
                .unwrap_or(0);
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
        let work = self.slot.resources.raster_work(frame.streams.raster_jobs)?;
        if !work.is_empty() && self.atlas.is_none() {
            self.atlas = Some(atlas::AtlasPipeline::new(self.context.device.clone(), self.graphics.layout)?);
        }
        self.graphics.textures.update(&self.slot.resources.sampled);
        let used = pending_uploads.used();
        if self.slot.upload.as_ref().is_none_or(|upload| upload.staging.size < used as u64 || upload.device.size < frame_used as u64) {
            let capacity = (used as u64).next_power_of_two().max(self.context.device.limits.non_coherent_atom_size);
            self.slot.upload = Some(Upload {
                staging: Buffer::frame_staging(&self.context.device, capacity, vk::BufferUsageFlags::TRANSFER_SRC)?,
                device: Buffer::new(
                    &self.context.device,
                    (frame_used as u64).next_power_of_two(),
                    vk::BufferUsageFlags::TRANSFER_DST | vk::BufferUsageFlags::STORAGE_BUFFER,
                    false,
                )?,
            });
        }
        let upload = self.slot.upload.as_mut().expect("the frame upload is allocated");
        upload.staging.write_at(0, std::slice::from_ref(frame.header));
        for stream in FrameStream::ALL {
            let offset = size_of::<FrameHeader>() + frame.header.offsets[stream as usize] as usize;
            upload.staging.write_at(offset, frame.stream_bytes(stream));
        }
        pending_uploads.stage(&mut upload.staging);
        upload.staging.flush(0, used)?;
        let command = self.slot.commands.begin()?;
        let raw = &self.context.device.raw;
        let push = FramePush {
            header: upload.device.address,
            curves: binding.curves,
            media: binding.media,
            target_extent_px: [target.extent.width as f32, target.extent.height as f32],
            curve_count: binding.curve_count,
            atlas_base: binding.atlas_base,
            cell: [0, 0, 0, octara_render::frame::abi::CLIP_ROOT],
            ..FramePush::default()
        };
        let transfer = [vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COPY)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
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
            raw.cmd_copy_buffer(command, upload.staging.raw, upload.device.raw, &[vk::BufferCopy::default().size(frame_used as u64)]);
            pending_uploads.record(raw, command, &upload.staging);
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
                for op in frame.streams.pass_ops {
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

fn validate_assets(frame: FrameView<'_>, assets: &FrameAssets) -> Result<(), VulkanError> {
    let pages: Vec<_> = assets.atlas_pages().collect();
    let curve_is_bound = |draw: CurveDraw| {
        draw.curve_space_id == CurveSpaceId::TRANSIENT
            || assets
                .curve(draw.curve_space_id)
                .is_some_and(|curve| u64::from(draw.first_band) + 2 * u64::from(draw.band_count) <= curve.curves.bands.len() as u64)
    };
    for draw in frame.streams.draws {
        match draw.decoded_payload() {
            Some(DrawPayload::Curve(curve)) if !curve_is_bound(curve) => return Err(VulkanError::Invalid("missing Vulkan curve binding")),
            Some(DrawPayload::Image(image)) if assets.image(image.texture_slot).is_none() => {
                return Err(VulkanError::Invalid("missing Vulkan image binding"));
            }
            Some(DrawPayload::Glyph(glyph)) if !pages.contains(&glyph.atlas_page) => {
                return Err(VulkanError::Invalid("missing Vulkan atlas page binding"));
            }
            _ => {}
        }
    }
    let side = octara_render::frame::assets::GlyphAtlasPolicy::page_size();
    if frame.streams.raster_jobs.iter().any(|job| {
        let [x, y, w, h] = job.rect_px;
        !pages.contains(&job.atlas_page)
            || !curve_is_bound(job.outline)
            || w <= 2
            || h <= 2
            || u64::from(x) + u64::from(w) > u64::from(side)
            || u64::from(y) + u64::from(h) > u64::from(side)
    }) {
        return Err(VulkanError::Invalid("invalid Vulkan atlas raster job"));
    }
    Ok(())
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
