//! Commands for scoped Vulkan attachment rendering.

use super::targets::Attachment;
use super::*;
use std::ops::Range;

pub(super) fn begin_pass(
    device: &Device,
    command: vk::CommandBuffer,
    color: &Attachment,
    depth: &Attachment,
    clear: [f32; 4],
    preserve: bool,
    preserve_depth: bool,
) {
    let extent = color.texture.size();
    let color = vk::RenderingAttachmentInfo::default()
        .image_view(color.texture.view())
        .image_layout(Access::COLOR_ATTACHMENT.layout)
        .load_op(if preserve { vk::AttachmentLoadOp::LOAD } else { vk::AttachmentLoadOp::CLEAR })
        .store_op(vk::AttachmentStoreOp::STORE)
        .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: clear } });
    let depth_view = vk::RenderingAttachmentInfo::default()
        .image_view(depth.texture.view())
        .image_layout(Access::DEPTH_ATTACHMENT.layout)
        .load_op(if preserve_depth { vk::AttachmentLoadOp::LOAD } else { vk::AttachmentLoadOp::CLEAR })
        .store_op(vk::AttachmentStoreOp::STORE)
        .clear_value(vk::ClearValue { depth_stencil: vk::ClearDepthStencilValue { depth: 0.0, stencil: 0 } });
    let attachments = [color];
    let render =
        vk::RenderingInfo::default().render_area(area(extent)).layer_count(1).color_attachments(&attachments).depth_attachment(&depth_view);
    // SAFETY: The caller prepared and retained both attachments at compatible layouts.
    unsafe { device.raw().cmd_begin_rendering(command, &render) };
}

pub(super) fn set_globals(
    device: &Device,
    pipelines: &Pipelines,
    command: vk::CommandBuffer,
    globals: &[f32; 4],
    headers: vk::DeviceAddress,
    extent: [u32; 2],
) {
    let mut push = [0_u8; 24];
    push[..16].copy_from_slice(bytemuck::bytes_of(globals));
    push[16..].copy_from_slice(&headers.to_ne_bytes());
    let mut stages = vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT;
    if device.mesh.is_some() {
        stages |= vk::ShaderStageFlags::MESH_EXT;
    }
    // SAFETY: The draw layout declares 24-byte push constants in all active stages.
    unsafe {
        device.raw().cmd_set_viewport(command, 0, &[viewport(extent)]);
        device.raw().cmd_push_constants(command, pipelines.draw_layout(), stages, 0, &push);
    }
}

pub(super) fn clear_damage(device: &Device, command: vk::CommandBuffer, rect: vk::Rect2D, clear: [f32; 4]) {
    let attachment = vk::ClearAttachment {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        color_attachment: 0,
        clear_value: vk::ClearValue { color: vk::ClearColorValue { float32: clear } },
    };
    let rect = vk::ClearRect { rect, base_array_layer: 0, layer_count: 1 };
    // SAFETY: The explicit rectangle is within the current color attachment.
    unsafe { device.raw().cmd_clear_attachments(command, &[attachment], &[rect]) };
}

pub(super) fn damage_area(damage: &DamageRect) -> vk::Rect2D {
    let [x, y, width, height] = damage.pixels_rect();
    vk::Rect2D { offset: vk::Offset2D { x: x as i32, y: y as i32 }, extent: vk::Extent2D { width, height } }
}

pub(super) fn target_access(layout: vk::ImageLayout) -> Access {
    match layout {
        vk::ImageLayout::UNDEFINED => Access::UNDEFINED,
        vk::ImageLayout::PRESENT_SRC_KHR => Access::PRESENT,
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL => Access::TRANSFER_SRC,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL => Access::TRANSFER_DST,
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL => Access::FRAGMENT_READ,
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL => Access::COLOR_ATTACHMENT,
        _ => Access {
            layout,
            stage: vk::PipelineStageFlags2::ALL_COMMANDS,
            access: vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE,
        },
    }
}

pub(super) fn record_draw(device: &Device, command: vk::CommandBuffer, range: Range<u32>) {
    // SAFETY: Bound instance buffers contain the planner's range for this batch.
    unsafe { device.raw().cmd_draw(command, 4, range.end - range.start, 0, range.start) };
}

pub(super) fn record_mesh(device: &Device, pipelines: &Pipelines, command: vk::CommandBuffer, range: Range<u32>) -> u32 {
    let mesh = device.mesh.as_ref().expect("enabled Vulkan mesh feature");
    let mut start = range.start;
    let mut calls = 0;
    while start < range.end {
        // Every device supporting VK_EXT_mesh_shader permits at least 1024 groups.
        let count = (range.end - start).min(1024);
        // SAFETY: The bound mesh pipeline declares a base instance at offset 24
        // and the dispatched group indices stay within this batch's draw data.
        unsafe {
            device.raw().cmd_push_constants(command, pipelines.draw_layout(), vk::ShaderStageFlags::MESH_EXT, 24, &start.to_ne_bytes());
            mesh.cmd_draw_mesh_tasks(command, count, 1, 1);
        }
        calls += 1;
        start += count;
    }
    calls
}
