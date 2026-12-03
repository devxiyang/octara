use super::{ATLAS_SIDE, WindowGlyphs};
use crate::{GpuContext, memory};
use ash::vk;

/// Records the counted R8 atlas draws after the visible primitive scan.
pub(crate) unsafe fn record_atlas(context: &GpuContext, glyphs: &WindowGlyphs, command: vk::CommandBuffer) {
    let raw = &context.device.raw;
    let memory = [vk::MemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
        .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::DRAW_INDIRECT | vk::PipelineStageFlags2::VERTEX_SHADER)
        .dst_access_mask(vk::AccessFlags2::INDIRECT_COMMAND_READ | vk::AccessFlags2::SHADER_STORAGE_READ)];
    let area = vk::Rect2D { offset: vk::Offset2D::default(), extent: vk::Extent2D { width: ATLAS_SIDE, height: ATLAS_SIDE } };
    let viewport = vk::Viewport::default().width(ATLAS_SIDE as f32).height(ATLAS_SIDE as f32).max_depth(1.0);
    let color = vk::ImageAspectFlags::COLOR;
    let attachment = (
        vk::ImageLayout::GENERAL,
        vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
        vk::AccessFlags2::COLOR_ATTACHMENT_READ | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
    );
    let sampling = (vk::ImageLayout::GENERAL, vk::PipelineStageFlags2::FRAGMENT_SHADER, vk::AccessFlags2::SHADER_SAMPLED_READ);
    // SAFETY: The caller owns the recording and retains the glyph generations until submission retires.
    unsafe {
        raw.cmd_bind_pipeline(command, vk::PipelineBindPoint::COMPUTE, context.paged().pipelines.atlas_prepare);
        raw.cmd_dispatch(command, 1, 1, 1);
        raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().memory_barriers(&memory));
        for (index, image) in glyphs.layers.iter().enumerate() {
            let prior = (
                vk::ImageLayout::GENERAL,
                vk::PipelineStageFlags2::ALL_COMMANDS,
                vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE,
            );
            let begin = [memory::image_barrier(image.raw, color, prior, attachment)];
            raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&begin));
            let colors = [vk::RenderingAttachmentInfo::default()
                .image_view(image.view)
                .image_layout(vk::ImageLayout::GENERAL)
                .load_op(vk::AttachmentLoadOp::LOAD)
                .store_op(vk::AttachmentStoreOp::STORE)];
            let rendering = vk::RenderingInfo::default().render_area(area).layer_count(1).color_attachments(&colors);
            raw.cmd_begin_rendering(command, &rendering);
            raw.cmd_set_viewport(command, 0, &[viewport]);
            raw.cmd_set_scissor(command, 0, &[area]);
            raw.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, context.paged().pipelines.atlas_draws[index]);
            let offset = index as u64 * 20;
            raw.cmd_draw_indirect_count(command, glyphs.draws.raw, offset, glyphs.draws.raw, offset + 16, 1, 16);
            raw.cmd_end_rendering(command);
            let end = [memory::image_barrier(image.raw, color, attachment, sampling)];
            raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&end));
        }
    }
}
