//! Bindings and commands for one packed Vulkan draw batch.

use super::{
    buffers::{DrawInputs, Images},
    commands::{record_draw, record_mesh},
    *,
};
use octara_render::plan::{BINDLESS_ARRAY, PlannedBatch};
use std::ops::Range;

impl Encoder {
    pub(super) fn draw_batch(
        &mut self,
        context: &DrawContext<'_>,
        batch: &PlannedBatch,
        core: bool,
        damage: Option<&DamageRect>,
        mesh_batches: &mut u32,
    ) -> Result<u32, String> {
        if let Some(draws) = context.mesh_cuts.get(context.root_packet, batch) {
            if damage.is_some_and(|damage| batch.visible_ranges(damage.rect(), context.spatial, |_| {}) == 0) {
                return Ok(0);
            }
            let context = DrawContext { buffers: context.buffers.with_draws(draws), ..*context };
            if self.bind(&context, &batch.draw, core, true, None)?.is_some() {
                let calls = record_mesh(&self.device, &self.pipelines, context.command, 0..1);
                *mesh_batches += calls;
                return Ok(calls);
            }
            return Ok(0);
        }
        if let Some(indirect) = damage.and_then(|damage| context.compaction.get(batch, *damage)) {
            let context = DrawContext { buffers: context.buffers.with_draws(indirect.draws), ..*context };
            if self.bind(&context, &batch.draw, core, false, None)?.is_some() {
                indirect.draw(&self.device, context.command);
                return Ok(1);
            }
            return Ok(0);
        }
        let Some(kind) = self.bind(context, &batch.draw, core, batch.mesh, None)? else {
            return Ok(0);
        };
        let mut calls = 0;
        let mut draw = |range: Range<u32>| {
            if kind.mesh() {
                let mesh = record_mesh(&self.device, &self.pipelines, context.command, range);
                *mesh_batches += mesh;
                calls += mesh;
            } else {
                record_draw(&self.device, context.command, range);
                calls += 1;
            }
        };
        if let Some(damage) = damage {
            batch.visible_ranges(damage.rect(), context.spatial, draw);
        } else {
            draw(batch.instances.clone());
        }
        Ok(calls)
    }

    pub(super) fn draw_range(
        &mut self,
        context: &DrawContext<'_>,
        draw: &Draw,
        range: Range<u32>,
        backdrop: Option<vk::ImageView>,
    ) -> Result<(), String> {
        if self.bind(context, draw, false, false, backdrop)?.is_some() {
            record_draw(&self.device, context.command, range);
        }
        Ok(())
    }

    fn bind(
        &mut self,
        context: &DrawContext<'_>,
        draw: &Draw,
        core: bool,
        mesh: bool,
        backdrop: Option<vk::ImageView>,
    ) -> Result<Option<DrawKind>, String> {
        let mut images =
            Images { atlas: self.atlas.empty_array().view(), layer: self.atlas.empty_layer().view(), sampler: context.sampler };
        let mut projection = None;
        let kind = match *draw {
            Draw::Quad if core => DrawKind::QuadCore,
            Draw::Quad => DrawKind::Quad,
            Draw::Cutout => DrawKind::Cutout,
            Draw::Shadow => DrawKind::Shadow,
            Draw::Image(BINDLESS_ARRAY) => {
                if core {
                    DrawKind::IndexedImageCore
                } else {
                    DrawKind::IndexedImage
                }
            }
            Draw::Glyph(BINDLESS_ARRAY) => DrawKind::IndexedGlyph,
            Draw::Image(array) => {
                images.atlas = self.atlas.texture(array).view();
                if core { DrawKind::ImageCore } else { DrawKind::Image }
            }
            Draw::Glyph(array) => {
                images.atlas = self.atlas.texture(array).view();
                DrawKind::Glyph
            }
            Draw::Layer(index) => {
                let Some(layer) = context.targets.pass(index) else { return Ok(None) };
                images.layer = layer.texture.view();
                projection = context.projections[index];
                if projection.is_some() { DrawKind::ProjectedLayer } else { DrawKind::Image }
            }
            Draw::CustomPass(index) => {
                let Some(texture) = context.canvases.textures[index].as_ref() else { return Ok(None) };
                images.layer = texture.view();
                DrawKind::Image
            }
            Draw::Material(_) => DrawKind::Material,
            Draw::External(index) => {
                let Some(view) = context.external.view(index) else { return Ok(None) };
                images.layer = view;
                DrawKind::Image
            }
            Draw::Backdrop(_) => {
                images.layer = backdrop.expect("rendered Vulkan backdrop");
                DrawKind::Image
            }
            Draw::Sample(_) | Draw::RequestedMaterial(_) => unreachable!("resolved Vulkan batch"),
        };
        let kind = if mesh && self.device.mesh.is_some() { kind.with_mesh() } else { kind };
        let pipeline = if let Draw::Material(material) = draw {
            self.pipelines.material(material, context.format, context.depth)?
        } else {
            self.pipelines.draw(kind, context.format, context.depth)?
        };
        let inputs = DrawInputs { buffers: context.buffers, globals: context.globals, projection, images };
        let set = self.descriptors.draw(context.slot, kind, inputs, &self.pipelines)?;
        // SAFETY: All dependencies are retained in the current frame and
        // participate in a shared pipeline layout.
        unsafe {
            let raw = self.device.raw();
            raw.cmd_bind_pipeline(context.command, vk::PipelineBindPoint::GRAPHICS, pipeline);
            let atlas = self.textures.as_ref().filter(|_| kind.indexed()).map(|table| table.set(context.slot));
            let sets = [set, atlas.unwrap_or_default()];
            raw.cmd_bind_descriptor_sets(
                context.command,
                vk::PipelineBindPoint::GRAPHICS,
                self.pipelines.draw_layout(),
                0,
                &sets[..1 + usize::from(atlas.is_some())],
                &[],
            );
        }
        Ok(Some(kind))
    }
}

#[derive(Clone, Copy)]
pub(super) struct DrawContext<'a> {
    pub(super) slot: usize,
    pub(super) command: vk::CommandBuffer,
    pub(super) format: vk::Format,
    pub(super) depth: vk::Format,
    pub(super) buffers: Buffers,
    pub(super) globals: BufferSlice,
    pub(super) projections: &'a [Option<BufferSlice>],
    pub(super) targets: &'a Attachments,
    pub(super) canvases: &'a Outputs,
    pub(super) external: &'a FrameTextures,
    pub(super) spatial: &'a [CompositorSlot],
    pub(super) sampler: vk::Sampler,
    pub(super) compaction: &'a compaction::Recorded,
    pub(super) mesh_cuts: &'a mesh::Cuts,
    pub(super) root_packet: Option<usize>,
}
