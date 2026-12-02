//! Metal pipeline and resource bindings for packed scene geometry.

use super::*;
use crate::{external::MetalImage, prepare::ShadowCut};
use octara_kernel::ScanRect;
use octara_render::plan::{ArrayId, PlannedBatch};
use std::{cell::Cell, ops::Range};

pub(super) struct SceneEncoder<'a, 'frame> {
    pub(super) renderer: &'a Render<'frame>,
    pub(super) encoder: &'a Encoder,
    pub(super) format: MTLPixelFormat,
    pub(super) depth: MTLPixelFormat,
    pub(super) damage: Option<DamageRect>,
    pub(super) buffer: &'a Buffer,
    pub(super) buffers: &'a DrawBuffers,
    pub(super) globals: usize,
    pub(super) ranks: [u32; 2],
    pub(super) mesh_batches: &'a Cell<u32>,
    pub(super) bound_pipeline: Cell<usize>,
    pub(super) bound_atlas: Cell<Option<ArrayId>>,
    pub(super) sampler_bound: Cell<bool>,
}

impl<'a> SceneEncoder<'a, '_> {
    pub(super) fn depth_stage(&self, core: bool) {
        if self.depth != MTLPixelFormat::Invalid {
            let pipelines = self.renderer.pipelines;
            let state = if core { &pipelines.core } else { &pipelines.blend };
            self.encoder.setDepthStencilState(Some(state));
        }
    }

    pub(super) fn use_packet(&mut self, packet: &'a DrawPacket) {
        let Some(chunk) = packet.resident() else {
            if self.ranks != [0; 2] {
                self.renderer.bind_arena(self.encoder, self.globals);
                self.buffer = self.renderer.buffer;
                self.buffers = &self.renderer.frame.buffers;
                self.ranks = [0; 2];
            }
            return;
        };
        let storage = chunk.storage.as_ref().expect("prepared Metal chunk storage");
        let buffer = self.renderer.chunk_pool.buffer(storage.page);
        let offsets = [(5, storage.buffers.clips), (10, storage.buffers.chunks)];
        let ranks = [chunk.rank_base, chunk.rank_count];
        self.ranks = ranks;
        // Painter ranks are frame-local. All geometry and headers remain immutable in their heap page.
        unsafe {
            self.encoder.setVertexBytes_length_atIndex(std::ptr::NonNull::from(&ranks).cast(), size_of_val(&ranks), 1);
            if std::ptr::eq(self.buffer, buffer) {
                for (slot, offset) in offsets {
                    self.encoder.setVertexBufferOffset_atIndex(offset, slot);
                    self.encoder.setFragmentBufferOffset_atIndex(offset, slot);
                }
            } else {
                for (slot, offset) in offsets.into_iter().chain([(2, 0), (6, 0), (7, 0)]) {
                    self.encoder.setVertexBuffer_offset_atIndex(Some(&**buffer), offset, slot);
                    self.encoder.setFragmentBuffer_offset_atIndex(Some(&**buffer), offset, slot);
                }
                self.buffer = buffer;
            }
        }
        self.buffers = &storage.buffers;
    }

    pub(super) fn batches(&self, batches: &[PlannedBatch], core: bool) -> u32 {
        batches.iter().map(|batch| self.batch(batch, core)).sum()
    }

    pub(super) fn chunk_blended(&self, batches: &[PlannedBatch], cuts: &[ShadowCut]) -> u32 {
        if cuts.is_empty() {
            return self.batches(batches, false);
        }
        batches
            .iter()
            .map(|batch| {
                let cuts = if batch.draw == Draw::Shadow {
                    let start = cuts.partition_point(|cut| cut.instance < batch.instances.start);
                    let end = cuts.partition_point(|cut| cut.instance < batch.instances.end);
                    &cuts[start..end]
                } else {
                    &[]
                };
                self.batch_with_cuts(batch, false, cuts)
            })
            .sum()
    }

    pub(super) fn batch(&self, batch: &PlannedBatch, core: bool) -> u32 {
        self.batch_with_cuts(batch, core, &[])
    }

    fn batch_with_cuts(&self, batch: &PlannedBatch, core: bool, cuts: &[ShadowCut]) -> u32 {
        if let Draw::Layer(index) = batch.draw
            && self.renderer.targets.composite(index).is_none()
        {
            return 0;
        }
        let mut bound = None;
        let mut count = 0;
        let mesh = if !core && (batch.mesh || cuts.iter().any(|cut| cut.hole.is_some())) {
            let renderer = self.renderer;
            renderer.pipelines.hollow.state(pipeline(renderer.frame, &renderer.targets.blur, &batch.draw, core), self.format, self.depth)
        } else {
            None
        };
        let mut draw = |instances: Range<u32>, hole: Option<[f32; 4]>| {
            let mesh = mesh.filter(|_| batch.mesh || hole.is_some());
            if bound != Some(mesh.is_some()) {
                self.bind_batch(&batch.draw, core, mesh);
                if mesh.is_some() {
                    self.bind_mesh();
                }
                bound = Some(mesh.is_some());
            }
            if mesh.is_some() {
                let calls = self.draw_mesh(instances, hole);
                self.mesh_batches.set(self.mesh_batches.get() + calls);
                count += calls;
                return;
            }
            // The selected buffers cover exactly the planner's instance range.
            unsafe {
                self.encoder.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                    MTLPrimitiveType::TriangleStrip,
                    0,
                    4,
                    instances.len(),
                    instances.start as usize,
                );
            }
            count += 1;
        };
        let mut visible = |instances: Range<u32>| {
            let first = cuts.partition_point(|cut| cut.instance < instances.start);
            let end = cuts.partition_point(|cut| cut.instance < instances.end);
            if first == end {
                draw(instances, None);
                return;
            }
            let [width, height] = self.renderer.frame.passes[0].bounds.size;
            let viewport = self.damage.unwrap_or_else(|| DamageRect::from_scan_rect(ScanRect::new(0, 0, width as i32, height as i32)));
            let clip = viewport.scan_rect();
            let mut next = instances.start;
            for cut in &cuts[first..end] {
                if next < cut.instance {
                    draw(next..cut.instance, None);
                }
                if mesh.is_some() && cut.hole.is_some() {
                    draw(cut.instance..cut.instance + 1, cut.hole);
                } else {
                    let mut clamped = false;
                    for strip in &cut.strips {
                        let strip = DamageRect::from_scan_rect(strip.scan_rect().intersection(clip));
                        if !strip.is_empty() {
                            scissor(self.encoder, strip);
                            draw(cut.instance..cut.instance + 1, None);
                            clamped = true;
                        }
                    }
                    if clamped {
                        scissor(self.encoder, viewport);
                    }
                }
                next = cut.instance + 1;
            }
            if next < instances.end {
                draw(next..instances.end, None);
            }
        };
        if let Some(rect) = self.damage {
            batch.visible_ranges(rect.rect(), self.renderer.offsets, visible);
        } else {
            visible(batch.instances.clone());
        }
        count
    }

    fn bind_mesh(&self) {
        let arena = Some(&**self.renderer.buffer);
        let geometry = Some(&**self.buffer);
        // Mesh slots use the same retained buffer layout as the vertex stage.
        unsafe {
            self.encoder.setMeshBuffer_offset_atIndex(arena, self.globals, 0);
            self.encoder.setMeshBuffer_offset_atIndex(arena, self.renderer.spatial, 8);
            for (slot, offset) in [(5, self.buffers.clips), (6, self.buffers.draws), (10, self.buffers.chunks)] {
                self.encoder.setMeshBuffer_offset_atIndex(geometry, offset, slot);
            }
        }
    }

    fn draw_mesh(&self, instances: Range<u32>, hole: Option<[f32; 4]>) -> u32 {
        // This limit is supported on the GPU families that advertise mesh shaders.
        const GROUPS: u32 = 1024;
        let size = |width| MTLSize { width, height: 1, depth: 1 };
        let mut calls = 0;
        let mut start = instances.start;
        while start < instances.end {
            let count = (instances.end - start).min(GROUPS);
            let [rank_base, rank_count] = self.ranks;
            #[repr(C)]
            struct Dispatch {
                ranks_and_start: [u32; 4],
                hole: [f32; 4],
            }
            let dispatch =
                Dispatch { ranks_and_start: [rank_base, rank_count, start, u32::from(hole.is_some())], hole: hole.unwrap_or_default() };
            // The group ID addresses one instance in the bound draw array.
            unsafe {
                self.encoder.setMeshBytes_length_atIndex(std::ptr::NonNull::from(&dispatch).cast(), size_of_val(&dispatch), 1);
            }
            self.encoder.drawMeshThreadgroups_threadsPerObjectThreadgroup_threadsPerMeshThreadgroup(size(count as usize), size(0), size(4));
            calls += 1;
            start += count;
        }
        calls
    }

    fn bind_batch(&self, draw: &Draw, core: bool, mesh: Option<&ProtocolObject<dyn MTLRenderPipelineState>>) {
        let encoder = self.encoder;
        let renderer = self.renderer;
        let state = if let Some(mesh) = mesh {
            mesh
        } else if let Draw::Backdrop(index) = *draw
            && let Some(shader) = &renderer.frame.shader_backdrops[index]
        {
            &*shader.state
        } else {
            match *draw {
                Draw::Material(ref material) => renderer.pipelines.material_state(material, self.format, self.depth),
                _ => renderer.pipelines.state(pipeline(renderer.frame, &renderer.targets.blur, draw, core), self.format, self.depth),
            }
        };
        let state_addr = std::ptr::from_ref(state).addr();
        if self.bound_pipeline.get() != state_addr {
            encoder.setRenderPipelineState(state);
            self.bound_pipeline.set(state_addr);
        }
        let DrawBuffers { draws, quads, shadows, images, glyphs, glyph_draws, glyph_clips, gradients, materials, .. } = self.buffers;
        let payload = match *draw {
            Draw::Quad | Draw::Cutout => quads,
            Draw::Shadow => shadows,
            Draw::Image(_) | Draw::Layer(_) | Draw::External(_) | Draw::CustomPass(_) => images,
            Draw::Glyph(_) => glyphs,
            Draw::Material(_) | Draw::Backdrop(_) => materials,
            _ => unreachable!("paint resolved before recording"),
        };
        if let Draw::Glyph(id) = *draw {
            // Each offset addresses the payload for the selected shader ABI binding.
            unsafe {
                encoder.setVertexBufferOffset_atIndex(*payload, 2);
                encoder.setFragmentBufferOffset_atIndex(*payload, 2);
                encoder.setVertexBufferOffset_atIndex(*glyph_draws, 6);
                encoder.setFragmentBufferOffset_atIndex(*glyph_draws, 6);
                encoder.setVertexBufferOffset_atIndex(*glyph_clips, 7);
                encoder.setFragmentBufferOffset_atIndex(*glyph_clips, 7);
            }
            // Glyph lookups use the array and slice assigned by atlas preparation.
            if self.bound_atlas.get() != Some(id) {
                renderer.atlases.bind(encoder, id);
                self.bound_atlas.set(Some(id));
            }
        } else {
            // Indices and payload layouts are fixed by the frame-plan and Metal shader ABI.
            unsafe {
                encoder.setVertexBufferOffset_atIndex(*draws, 6);
                encoder.setFragmentBufferOffset_atIndex(*draws, 6);
                encoder.setFragmentBufferOffset_atIndex(*payload, 2);
                encoder.setFragmentBufferOffset_atIndex(*gradients, 7);
                match *draw {
                    Draw::Image(id) => {
                        if self.bound_atlas.get() != Some(id) {
                            renderer.atlases.bind(encoder, id);
                            self.bound_atlas.set(Some(id));
                        }
                        if !self.sampler_bound.replace(true) {
                            encoder.setFragmentSamplerState_atIndex(Some(&renderer.pipelines.sampler), 3);
                        }
                    }
                    Draw::Layer(index) => {
                        self.bound_atlas.set(None);
                        encoder.setFragmentTexture_atIndex(renderer.targets.composite(index).map(|texture| &**texture), 4);
                        let pass = &renderer.frame.passes[index];
                        if let Some(matrix) = pass.transform {
                            let bounds = pass
                                .transition
                                .as_ref()
                                .and_then(|transition| transition.composite.as_ref())
                                .map_or(pass.bounds, |crossfade| crossfade.bounds);
                            let transform = CompositorSlot::projection(matrix, bounds.rect());
                            let bytes = octara_render::plan::bytemuck::bytes_of(&transform);
                            encoder.setVertexBytes_length_atIndex(std::ptr::NonNull::from(bytes).cast(), bytes.len(), 9);
                            if !self.sampler_bound.replace(true) {
                                encoder.setFragmentSamplerState_atIndex(Some(&renderer.pipelines.sampler), 3);
                            }
                        }
                    }
                    Draw::External(index) => {
                        self.bound_atlas.set(None);
                        encoder.setFragmentTexture_atIndex(Some(&self.external(index).texture), 4);
                        if !self.sampler_bound.replace(true) {
                            encoder.setFragmentSamplerState_atIndex(Some(&renderer.pipelines.sampler), 3);
                        }
                    }
                    Draw::CustomPass(index) => {
                        self.bound_atlas.set(None);
                        let texture = renderer.frame.custom_passes.textures[index].as_deref().expect("recorded custom pass output");
                        encoder.setFragmentTexture_atIndex(Some(texture), 4);
                        if !self.sampler_bound.replace(true) {
                            encoder.setFragmentSamplerState_atIndex(Some(&renderer.pipelines.sampler), 3);
                        }
                    }
                    Draw::Backdrop(index) => {
                        self.bound_atlas.set(None);
                        if let Some(shader) = &renderer.frame.shader_backdrops[index] {
                            shader.bind(encoder);
                        } else {
                            let glass = renderer.frame.glass[index].as_ref().expect("prepared native backdrop");
                            fragment_bytes(encoder, &glass.params, 11);
                            if let Some(blur) = renderer.targets.backdrops.work[index] {
                                renderer.targets.blur.bind_output(index, encoder, blur);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn external(&self, index: usize) -> &MetalImage {
        self.renderer.frame.external[index].as_ref().and_then(|handle| handle.downcast_ref()).expect("prepared Metal texture")
    }
}
