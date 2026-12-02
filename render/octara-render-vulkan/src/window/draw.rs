use super::{Target, generated::GeneratedDraws};
use crate::{
    GpuContext,
    extensions::DrawCheckpoints,
    memory::{self, Buffer, Image},
    scene::indirect_words,
};
use ash::vk;

#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn draw(
    context: &GpuContext,
    command: vk::CommandBuffer,
    target: &Target<'_>,
    depth: &Image,
    pipelines: [vk::Pipeline; 3],
    layout: vk::PipelineLayout,
    bindless: vk::DescriptorSet,
    glyph_atlas: vk::DescriptorSet,
    indirect: &Buffer,
    pages: u32,
    clear_color: [f32; 4],
    extensions: &DrawCheckpoints,
    generated: Option<&GeneratedDraws>,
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
                if let Some(generated) = generated {
                    generated.record(command, mode, indirect, at);
                } else {
                    device.cmd_draw_indirect_count(command, indirect.raw, at, indirect.raw, at + 16, 1, 16);
                }
            }
        }
        device.cmd_end_rendering(command);
    }
}
