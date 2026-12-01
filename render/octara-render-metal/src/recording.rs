//! Preparation and arena reuse for Metal command recording.

use super::{Command, FrameEncoding, MetalDeviceResources, MetalWindowState, PreparedFrame, SpatialPlacement, ring::ALIGNMENT};
use objc2_metal::MTLPixelFormat;
use octara_model::{capture::PaintSample, paint::FrameScene};
use octara_render::plan::{CompositorSlot, CompositorTable, FrameProfile, TargetInfo, bytemuck};
use std::sync::Arc;

impl MetalWindowState {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare(
        &mut self,
        resources: &mut MetalDeviceResources,
        command: &Command,
        list: &FrameScene,
        target: TargetInfo,
        output_format: MTLPixelFormat,
        sample: Option<PaintSample>,
        profile: &mut FrameProfile,
    ) -> Result<FrameEncoding, String> {
        resources.chunks.bind_atlas(resources.atlases.identity());
        let mut frame = PreparedFrame::default();
        if let Some(retained) = self.retained.take() {
            let reusable = retained.extent == target.extent
                && retained.format == output_format
                && retained.size == list.size
                && retained.scale == target.scale
                && retained.encoding.frame.atlas_epoch == resources.atlases.epoch()
                && retained.output_resolve == target.encode_output
                && retained.output_copyable == target.copyable;
            let mut encoding = retained.encoding;
            if reusable
                && let Some(table) = &mut encoding.table
                && table.update_into(list, target.scale, &mut resources.spatial_writes).is_some()
            {
                let writes = resources.spatial_writes.as_slice();
                profile.retained_prepare = true;
                if !writes.is_empty() {
                    if self.ring.idle(encoding.spatial.slot) {
                        self.ring.patch_spatial(encoding.spatial.slot, encoding.spatial.offset, writes);
                        profile.spatial_upload_bytes = (writes.len() * size_of::<CompositorSlot>()) as u64;
                    } else {
                        let slot = self.ring.next_slot(Some(encoding.geometry_slot))?;
                        let bytes = bytemuck::cast_slice(table.slots());
                        let offset = self.ring.writer(slot).write(bytes);
                        encoding.spatial = SpatialPlacement { slot, offset };
                        profile.spatial_upload_bytes = bytes.len() as u64;
                    }
                }
                return Ok(encoding);
            }
            if reusable
                && encoding.frame.can_reuse_packets()
                && list.scrolls.is_empty()
                && list.reveals().is_empty()
                && retained.manifest.ptr_eq(&Arc::downgrade(&list.chunks))
            {
                profile.retained_prepare = true;
                return Ok(encoding);
            }
            frame = encoding.frame;
        }
        let plan = resources.planner.prepare(list, target, sample, &mut resources.glyphs, &mut resources.chunks, |handles| {
            resources.atlases.validate_handles(handles)
        });
        self.transitions.plan(plan, target, sample.is_some(), &mut resources.transition_plan);
        frame.custom_passes = self.custom_passes.record(&resources.device, command, plan, target.scale, profile);
        let (table, atlas_upload_bytes) = resources.pack_plan(&mut frame, command, (output_format, target), &self.transitions)?;
        let uploads = &resources.preparation.uploads;
        let slots = uploads.controls.as_slice();
        let spatial = if slots.len() > 1 { bytemuck::cast_slice(slots) } else { &[] };
        let needed = ALIGNMENT + frame.buffer_bytes(uploads) + spatial.len();
        profile.instance_buffer_allocations = u32::from(self.ring.ensure_capacity(&resources.device, needed)?);
        let (chunk_bytes, chunk_allocations) = frame.upload_chunks(&resources.device, &mut resources.chunk_pool)?;
        profile.instance_buffer_allocations += chunk_allocations;
        let slot = self.ring.next_slot(None)?;
        let mut writer = self.ring.writer(slot);
        profile.instance_upload_bytes = chunk_bytes + frame.upload(uploads, &mut writer);
        profile.spatial_upload_bytes = spatial.len() as u64;
        let spatial = SpatialPlacement { slot, offset: writer.write(spatial) };
        profile.atlas_upload_bytes = atlas_upload_bytes;
        profile.atlas_prepare = frame.atlas_prepare;
        Ok(FrameEncoding { frame, table, geometry_slot: slot, spatial })
    }
}

impl MetalDeviceResources {
    fn pack_plan(
        &mut self,
        frame: &mut PreparedFrame,
        command: &Command,
        (format, target): (MTLPixelFormat, TargetInfo),
        history: &super::transition::History,
    ) -> Result<(Option<CompositorTable>, u64), String> {
        let mut plan = self.planner.take_plan();
        let result = frame.prepare(
            &mut self.preparation,
            &self.device,
            command,
            &mut self.atlases,
            &mut plan,
            (format, target, self.optimizations),
            &mut self.pipelines,
            &mut self.transition_plan,
            history,
            &mut self.draw_scheduler,
            &mut self.chunks,
        );
        let table = plan.passes[0].spatial.then(|| std::mem::take(&mut plan.spatial));
        self.planner.recycle_plan(plan);
        result.map(|bytes| (table, bytes))
    }
}
