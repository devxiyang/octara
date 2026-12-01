//! Resolves the retained working pixels to the requested output target.

use super::*;
use super::{commands::target_access, targets::viewport};

impl Encoder {
    pub(super) fn resolve_output(&mut self, frame: &mut Frame<'_>, prepared: &mut Prepared) -> Result<(), String> {
        let target = prepared.target;
        let source = &prepared.targets.backing.texture;
        frame.retain(source.retain());
        let command = frame.command();
        let format = target.format;
        let pipeline = self.pipelines.resolve(format, target.color)?;
        let set = self.descriptors.resolve(frame.slot(), source.view(), &self.pipelines)?;
        let range = vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(1).layer_count(1);
        let before = target_access(target.initial_layout);
        let after = target_access(target.final_layout);
        let rect = area(target.extent);
        let view = vk::RenderingAttachmentInfo::default()
            .image_view(target.view)
            .image_layout(Access::COLOR_ATTACHMENT.layout)
            .load_op(vk::AttachmentLoadOp::DONT_CARE)
            .store_op(vk::AttachmentStoreOp::STORE);
        let attachments = [view];
        let render = vk::RenderingInfo::default().render_area(rect).layer_count(1).color_attachments(&attachments);
        // SAFETY: The target is live through submission. The caller specifies
        // its layouts and waits for the external consumer before recording.
        unsafe {
            texture::barrier(&self.device, command, target.image, range, before, Access::COLOR_ATTACHMENT);
            let raw = self.device.raw();
            raw.cmd_begin_rendering(command, &render);
            raw.cmd_set_viewport(command, 0, &[viewport(target.extent)]);
            raw.cmd_set_scissor(command, 0, &[rect]);
            raw.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, pipeline);
            raw.cmd_bind_descriptor_sets(command, vk::PipelineBindPoint::GRAPHICS, self.pipelines.resolve_layout(), 0, &[set], &[]);
            raw.cmd_draw(command, 3, 1, 0, 0);
            raw.cmd_end_rendering(command);
            texture::barrier(&self.device, command, target.image, range, Access::COLOR_ATTACHMENT, after);
        }
        prepared.profile.render_passes += 1;
        prepared.profile.output_pixels = u64::from(target.extent[0]) * u64::from(target.extent[1]);
        Ok(())
    }
}
