use super::{
    COLOR, FramePush,
    assets::{RasterWork, image_sampled},
    graphics::{GRAPHICS_STAGES, graphics_pipeline, shader},
};
use crate::{VulkanError, context::Device, memory};
use ash::vk;
use std::sync::{Arc, atomic::Ordering};

pub(super) struct AtlasPipeline {
    device: Arc<Device>,
    vertex: vk::ShaderModule,
    fragment: vk::ShaderModule,
    raw: vk::Pipeline,
}

impl AtlasPipeline {
    pub(super) fn new(device: Arc<Device>, layout: vk::PipelineLayout) -> Result<Self, VulkanError> {
        let mut atlas = Self { device, vertex: vk::ShaderModule::null(), fragment: vk::ShaderModule::null(), raw: vk::Pipeline::null() };
        atlas.vertex = shader(&atlas.device, include_bytes!(concat!(env!("OUT_DIR"), "/frame_atlas.vert.spv")))?;
        atlas.fragment = shader(&atlas.device, include_bytes!(concat!(env!("OUT_DIR"), "/frame_atlas.frag.spv")))?;
        let color = vk::PipelineColorBlendAttachmentState::default().color_write_mask(vk::ColorComponentFlags::R);
        atlas.raw = graphics_pipeline(&atlas.device, layout, [atlas.vertex, atlas.fragment], vk::Format::R8_UNORM, color, None)?;
        Ok(atlas)
    }

    pub(super) fn record(&self, command: vk::CommandBuffer, layout: vk::PipelineLayout, work: &[RasterWork<'_>], mut push: FramePush) {
        let raw = &self.device.raw;
        let side = octara_render::frame::assets::GlyphAtlasPolicy::page_size();
        let extent = vk::Extent2D { width: side, height: side };
        let region = vk::Rect2D::default().extent(extent);
        let viewport = vk::Viewport::default().width(side as f32).height(side as f32).max_depth(1.0);
        let color = (
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            vk::AccessFlags2::COLOR_ATTACHMENT_READ | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        );
        let sampled = image_sampled();
        push.target_origin_px = [0.0; 2];
        push.target_extent_px = [side as f32; 2];
        for page in work {
            let image = &page.page.image;
            let initialized = page.page.initialized.load(Ordering::Acquire);
            let before =
                if initialized { sampled } else { (vk::ImageLayout::UNDEFINED, vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE) };
            let transitions = [memory::image_barrier(image.raw, COLOR, before, color)];
            let attachments = [vk::RenderingAttachmentInfo::default()
                .image_view(image.view)
                .image_layout(color.0)
                .load_op(if initialized { vk::AttachmentLoadOp::LOAD } else { vk::AttachmentLoadOp::DONT_CARE })
                .store_op(vk::AttachmentStoreOp::STORE)];
            let render = vk::RenderingInfo::default().render_area(region).layer_count(1).color_attachments(&attachments);
            // SAFETY: Each job clears its complete cell. The per-device lock serializes atlas layouts and submissions.
            unsafe {
                raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&transitions));
                raw.cmd_begin_rendering(command, &render);
                raw.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, self.raw);
                raw.cmd_set_viewport(command, 0, &[viewport]);
                raw.cmd_set_scissor(command, 0, &[region]);
                for job in &page.jobs {
                    push.cell = job.rect_px;
                    push.outline = [job.outline.curve_space_id.0, job.outline.first_band, job.outline.band_count, job.outline.fill_flags];
                    push.outline_bounds = job.outline.curve_bounds;
                    raw.cmd_push_constants(command, layout, GRAPHICS_STAGES, 0, bytemuck::bytes_of(&push));
                    raw.cmd_draw(command, 6, 1, 0, 0);
                }
                raw.cmd_end_rendering(command);
                let transitions = [memory::image_barrier(image.raw, COLOR, color, sampled)];
                raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&transitions));
            }
        }
    }
}

impl Drop for AtlasPipeline {
    fn drop(&mut self) {
        // SAFETY: The owning renderer waits for its submitted slot before destroying these objects.
        unsafe {
            self.device.raw.destroy_pipeline(self.raw, None);
            self.device.raw.destroy_shader_module(self.fragment, None);
            self.device.raw.destroy_shader_module(self.vertex, None);
        }
    }
}
