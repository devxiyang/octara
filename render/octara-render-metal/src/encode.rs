//! Records painter-order geometry and isolated layers into the caller's command buffer.

pub(crate) mod graph;
mod scene;

use super::atlas::Atlases;
use super::backdrop::{BackdropFrame, Blur, PreparedBlurTargets, copy_replay};
use super::pipeline::{Pipeline, Pipelines};
use super::prepare::{ChunkPool, DrawBuffers, DrawPacket, PreparedFrame};
use super::ring::Buffer;
use super::shader_backdrop::ShaderBackdrop;
use super::target::{
    Attachments, Command, Device, Encoder, Texture, TransitionTexture, WORKING_FORMAT, color_pass, fragment_bytes, fullscreen, render_pass,
    scissor,
};
use super::transition::Crossfade;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use octara_render::plan::transition::{TransitionChanges, TransitionRegion};
use octara_render::plan::{CompositorSlot, DamageRect, Draw, FrameProfile, PassBounds, Raster};
use scene::SceneEncoder;

#[derive(Default)]
pub(crate) struct LayerTargets {
    layers: Vec<Option<Texture>>,
    reused: Vec<bool>,
    composites: Vec<Option<Texture>>,
    published: Vec<Option<TransitionTexture>>,
    depths: Vec<Option<Texture>>,
    pub(crate) backdrops: BackdropFrame,
    blur: PreparedBlurTargets,
}

impl LayerTargets {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(
        &mut self,
        device: &Device,
        attachments: &mut Attachments,
        frame: &PreparedFrame,
        root: &ProtocolObject<dyn MTLTexture>,
        pipelines: &mut Pipelines,
        raster: &Raster,
        schedule: &graph::Schedule,
    ) -> Result<(), String> {
        let backdrops = &self.backdrops;
        attachments.begin_frame(frame.passes.len() - 1, frame.passes.iter().map(|pass| (pass.bounds.size, pass.depth)));
        if backdrops.replay.is_none() && !frame.glass.iter().flatten().any(|glass| glass.radius > 0.0) {
            attachments.blur.clear();
        }
        let blur = attachments.blur.prepare(device, backdrops, frame.passes[0].bounds, root.pixelFormat(), &schedule.blur)?;
        if backdrops.work.iter().any(Option::is_some) {
            for kind in [Pipeline::GlassDown, Pipeline::GlassUp] {
                pipelines.get(device, kind, WORKING_FORMAT, MTLPixelFormat::Invalid)?;
            }
        }
        let slots = &schedule.layers;
        let composite_slots = &schedule.crossfades;
        attachments.retain_graph_slots(slots.iter().chain(composite_slots).flatten().max().map_or(0, |slot| slot + 1));
        self.layers.push(None);
        self.reused.push(false);
        self.published.resize_with(frame.passes.len(), || None);
        let Self { layers, reused, composites, published, depths, .. } = self;
        for (index, pass) in frame.passes.iter().enumerate() {
            if index > 0 && !schedule.paint_order.contains(&index) {
                layers.push(None);
                reused.push(false);
                composites.push(None);
                depths.push(None);
                continue;
            }
            let composite = pass.transition.as_ref().and_then(|transition| transition.composite.as_ref());
            let retaining = pass.transition.as_ref().is_some_and(|transition| transition.retain);
            let composite_texture = if let Some(crossfade) = composite {
                pipelines.get(device, Pipeline::Crossfade, WORKING_FORMAT, MTLPixelFormat::Invalid)?;
                if retaining {
                    let lease = attachments.transition_target(device, crossfade.bounds.size)?;
                    let texture = lease.texture.clone();
                    published[index] = Some(lease);
                    Some(texture)
                } else {
                    let slot = composite_slots[index].expect("scheduled crossfade");
                    Some(attachments.transient_layer(device, slot, crossfade.bounds.size)?)
                }
            } else {
                None
            };
            composites.push(composite_texture);
            if index > 0 {
                reused.push(attachments.update_layer_content(index - 1, pass.cache.as_ref()));
                let layer = if pass.bounds.is_empty() {
                    None
                } else if retaining && composite.is_none() {
                    let lease = attachments.transition_target(device, pass.bounds.size)?;
                    let texture = lease.texture.clone();
                    published[index] = Some(lease);
                    Some(texture)
                } else if pass.cache.is_none()
                    && let Some(slot) = slots[index]
                {
                    Some(attachments.transient_layer(device, slot, pass.bounds.size)?)
                } else {
                    Some(attachments.layer(device, index - 1, pass.bounds.size)?)
                };
                layers.push(layer);
            }
            if index > 0 && (layers[index].is_none() || reused[index]) {
                depths.push(None);
                continue;
            }
            let depth = attachments.depth(device, pass.bounds.size, pass.depth)?;
            let format = layers[index].as_deref().unwrap_or(root).pixelFormat();
            let depth_format = depth.as_deref().map_or(MTLPixelFormat::Invalid, MTLTexture::pixelFormat);
            if index == 0 && matches!(raster, Raster::Damage(_)) {
                pipelines.get(device, Pipeline::Clear, format, depth_format)?;
            }
            if depth.is_some() && pass.segments.len() > 1 {
                pipelines.get(device, Pipeline::DepthReset, format, depth_format)?;
            }
            let mut seen = 0u32;
            for segment in &pass.segments {
                for core in [true, false] {
                    for batch in frame.segment_batches(segment, core) {
                        if matches!(batch.draw, Draw::Material(_))
                            || matches!(batch.draw, Draw::Backdrop(id) if frame.shader_backdrops[id].is_some())
                        {
                            continue;
                        }
                        let kind = pipeline(frame, &blur, &batch.draw, core);
                        let bit = 1u32 << kind as u32;
                        if seen & bit == 0 {
                            pipelines.get(device, kind, format, depth_format)?;
                            seen |= bit;
                        }
                    }
                }
            }
            depths.push(depth);
        }
        self.blur = blur;
        Ok(())
    }

    pub(crate) fn release_bindings(&mut self) {
        self.layers.clear();
        self.reused.clear();
        self.composites.clear();
        self.published.clear();
        self.depths.clear();
        self.blur = PreparedBlurTargets::default();
    }

    fn composite(&self, index: usize) -> Option<&Texture> {
        self.composites[index].as_ref().or(self.layers[index].as_ref())
    }

    pub(crate) fn transition_changes(&self, frame: &PreparedFrame, scale: f32) -> TransitionChanges<TransitionTexture> {
        let mut changes = TransitionChanges::default();
        for (mount, revision) in &frame.skipped_transitions {
            changes.record(mount.clone(), *revision, None);
        }
        for (index, pass) in frame.passes.iter().enumerate() {
            let Some(transition) = &pass.transition else { continue };
            if !transition.publish {
                continue;
            }
            let bounds = transition.composite.as_ref().map_or(pass.bounds, |crossfade| crossfade.bounds);
            let image = if transition.retain {
                self.published[index].as_ref().map(|texture| TransitionRegion { texture: texture.clone(), bounds, scale })
            } else {
                None
            };
            changes.record(transition.key.mount.clone(), transition.key.revision, image);
            if let Some(crossfade) = &transition.composite {
                changes.pin(transition.key.clone(), crossfade.old.clone());
            }
        }
        changes
    }

    pub(crate) fn backdrop_changes(&self, frame: &PreparedFrame, scale: f32) -> TransitionChanges<Texture> {
        let mut changes = TransitionChanges::default();
        for (shader, copied) in frame.shader_backdrops.iter().zip(&self.backdrops.shader_copies) {
            if *copied && let Some(shader) = shader {
                shader.record(&mut changes, scale);
            }
        }
        changes
    }
}

pub(crate) struct Render<'a> {
    pub(crate) frame: &'a PreparedFrame,
    pub(crate) pipelines: &'a Pipelines,
    pub(crate) targets: &'a LayerTargets,
    pub(crate) atlases: &'a Atlases,
    pub(crate) buffer: &'a Buffer,
    pub(crate) chunk_pool: &'a ChunkPool,
    pub(crate) spatial: usize,
    pub(crate) offsets: &'a [CompositorSlot],
    pub(crate) scale: f32,
}

#[derive(Clone, Copy)]
enum BackdropRead<'a> {
    Blur(usize, Blur),
    Shader(&'a ShaderBackdrop),
}

impl Render<'_> {
    pub(crate) fn encode(
        &self,
        command: &Command,
        root: &ProtocolObject<dyn MTLTexture>,
        background: [f32; 4],
        raster: &Raster,
        paint_order: &[usize],
        profile: &mut FrameProfile,
    ) -> Result<(), String> {
        let damage = match raster {
            Raster::Full => None,
            Raster::Damage(region) => Some(region.rectangles()),
            Raster::Reuse => return Ok(()),
        };
        for &index in paint_order {
            let prepared = &self.frame.passes[index];
            let layer = self.targets.layers[index].as_deref();
            if index == 0 {
                if let Some((target, area)) = self.targets.blur.replay().zip(self.targets.backdrops.replay) {
                    self.paint_pass(command, target, index, background, Some(std::slice::from_ref(&area)), profile)?;
                    for &rect in damage.expect("replay commits damaged pixels") {
                        copy_replay(command, target, root, rect, profile)?;
                    }
                } else {
                    self.paint_pass(command, root, index, background, damage, profile)?;
                }
            } else if let Some(layer) = layer
                && !self.targets.reused[index]
            {
                profile.layer_pixels += u64::from(prepared.bounds.size[0]) * u64::from(prepared.bounds.size[1]);
                self.paint_pass(command, layer, index, [0.0; 4], None, profile)?;
            }
            if let Some(crossfade) = prepared.transition.as_ref().and_then(|transition| transition.composite.as_ref()) {
                let target = self.targets.composites[index].as_deref().expect("prepared crossfade output");
                self.crossfade(command, target, layer, prepared.bounds, crossfade, profile)?;
            }
        }
        Ok(())
    }

    fn paint_pass(
        &self,
        command: &Command,
        target: &ProtocolObject<dyn MTLTexture>,
        index: usize,
        clear: [f32; 4],
        damage: Option<&[DamageRect]>,
        profile: &mut FrameProfile,
    ) -> Result<(), String> {
        let prepared = &self.frame.passes[index];
        let depth = self.targets.depths[index].as_deref();
        let depth_format = depth.map_or(MTLPixelFormat::Invalid, MTLTexture::pixelFormat);
        let format = target.pixelFormat();
        let mut load = damage.is_some();
        let mut continuation = None;
        let mesh_batches = std::cell::Cell::new(0);

        // An empty scene still clears the output. A new depth segment can discard its
        // previous depth while preserving the painter prefix already in the color attachment.
        for (segment_index, segment) in prepared.segments.iter().map(Some).chain(prepared.segments.is_empty().then_some(None)).enumerate() {
            let mut reset = false;
            let mut encoder = if let Some((encoder, depth_written)) = continuation.take() {
                reset = depth_written;
                encoder
            } else {
                let encoder = if index == 0 && segment_index == 0 && self.targets.backdrops.replay.is_some() {
                    color_pass(command, target, depth, MTLLoadAction::DontCare, clear)?
                } else {
                    render_pass(command, target, depth, load, clear)?
                };
                profile.render_passes += 1;
                encoder
            };
            let mut depth_written = false;
            for damage in damage.into_iter().flatten().copied().map(Some).chain(damage.is_none().then_some(None)) {
                if let Some(rect) = damage {
                    scissor(&encoder, rect);
                    if segment_index == 0 {
                        encoder.setRenderPipelineState(self.pipelines.state(Pipeline::Clear, format, depth_format));
                        if depth.is_some() {
                            encoder.setDepthStencilState(Some(&self.pipelines.always));
                        }
                        fragment_bytes(&encoder, &clear, 0);
                        fullscreen(&encoder);
                    }
                }
                if reset {
                    encoder.setRenderPipelineState(self.pipelines.state(Pipeline::DepthReset, format, depth_format));
                    encoder.setDepthStencilState(Some(&self.pipelines.reset_depth));
                    fullscreen(&encoder);
                }
                if let Some(globals) = prepared.globals {
                    self.bind_arena(&encoder, globals);
                    let mut draws = SceneEncoder {
                        renderer: self,
                        encoder: &encoder,
                        format,
                        depth: depth_format,
                        damage,
                        buffer: self.buffer,
                        buffers: &self.frame.buffers,
                        globals,
                        ranks: [0; 2],
                        mesh_batches: &mesh_batches,
                        bound_pipeline: std::cell::Cell::new(0),
                        bound_atlas: std::cell::Cell::new(None),
                        sampler_bound: std::cell::Cell::new(false),
                    };
                    let packets = segment.map_or(&[][..], |range| &self.frame.packets[range.clone()]);
                    let visible = |packet: &&DrawPacket| packet.visible(damage);
                    let last = packets
                        .iter()
                        .rev()
                        .filter(visible)
                        .find_map(|packet| packet.batches(self.frame, false).last().map(|batch| (packet, batch)));
                    let mut backdrop_read = None;
                    let mut skip_last = false;
                    if let Some((packet, last)) = last
                        && let Draw::Backdrop(id) = last.draw
                    {
                        if self.frame.glass[id].as_ref().is_some_and(|glass| glass.radius > 0.0) {
                            skip_last = true;
                            backdrop_read = self.targets.backdrops.work[id].map(|blur| (BackdropRead::Blur(id, blur), packet, last));
                        } else if let Some(shader) = self.frame.shader_backdrops[id].as_ref() {
                            if shader.prefix_region().is_some() {
                                skip_last = true;
                                if self.targets.backdrops.shader_copies[id] {
                                    backdrop_read = Some((BackdropRead::Shader(shader), packet, last));
                                }
                            } else {
                                profile.retained_backdrops += 1;
                            }
                        }
                    }
                    draws.depth_stage(true);
                    for packet in packets.iter().rev().filter(visible) {
                        let batches = packet.batches(self.frame, true);
                        if !batches.is_empty() {
                            draws.use_packet(packet);
                            profile.draw_batches += draws.batches(batches, true);
                            depth_written = depth.is_some();
                        }
                    }
                    draws.depth_stage(false);
                    for packet in packets.iter().filter(visible) {
                        let mut batches = packet.batches(self.frame, false);
                        if skip_last && last.is_some_and(|(tail, _)| std::ptr::eq(tail, packet)) {
                            batches = &batches[..batches.len() - 1];
                        }
                        if batches.is_empty() {
                            continue;
                        }
                        draws.use_packet(packet);
                        let cuts = packet.resident().map_or(&[][..], |chunk| chunk.shadow_cuts.as_slice());
                        profile.draw_batches += draws.chunk_blended(batches, cuts);
                        profile.material_batches += batches.iter().filter(|batch| matches!(batch.draw, Draw::Material(_))).count() as u32;
                    }
                    if let Some((read, packet, batch)) = backdrop_read {
                        encoder.endEncoding();
                        match read {
                            BackdropRead::Blur(id, blur) => self.targets.blur.encode(id, blur, command, self.pipelines, target, profile)?,
                            BackdropRead::Shader(shader) => shader.copy(command, target, profile)?,
                        }
                        encoder = render_pass(command, target, depth, true, clear)?;
                        if let BackdropRead::Blur(id, _) = read {
                            self.targets.blur.wait_for_output(id, &encoder);
                        }
                        profile.render_passes += 1;
                        if let Some(rect) = damage {
                            scissor(&encoder, rect);
                        }
                        self.bind_arena(&encoder, globals);
                        let mut draws = SceneEncoder {
                            renderer: self,
                            encoder: &encoder,
                            format,
                            depth: depth_format,
                            damage,
                            buffer: self.buffer,
                            buffers: &self.frame.buffers,
                            globals,
                            ranks: [0; 2],
                            mesh_batches: &mesh_batches,
                            bound_pipeline: std::cell::Cell::new(0),
                            bound_atlas: std::cell::Cell::new(None),
                            sampler_bound: std::cell::Cell::new(false),
                        };
                        draws.use_packet(packet);
                        draws.depth_stage(false);
                        profile.draw_batches += draws.batch(batch, false);
                        depth_written = false;
                    }
                }
            }
            if segment_index + 1 < prepared.segments.len() {
                continuation = Some((encoder, depth_written));
            } else {
                encoder.endEncoding();
            }
            load = true;
        }
        profile.mesh_batches += mesh_batches.get();
        Ok(())
    }

    fn crossfade(
        &self,
        command: &Command,
        target: &ProtocolObject<dyn MTLTexture>,
        current: Option<&ProtocolObject<dyn MTLTexture>>,
        current_bounds: PassBounds,
        crossfade: &Crossfade,
        profile: &mut FrameProfile,
    ) -> Result<(), String> {
        let old = &crossfade.old.region;
        let [x, y, w, h] = crossfade.bounds.rect();
        let params = [[x, y, old.scale / self.scale, crossfade.progress], old.bounds.rect(), current_bounds.rect()];
        let encoder = render_pass(command, target, None, false, [0.0; 4])?;
        encoder.setRenderPipelineState(self.pipelines.state(Pipeline::Crossfade, WORKING_FORMAT, MTLPixelFormat::Invalid));
        fragment_bytes(&encoder, &params, 0);
        // Both inputs are private shader-readable colors. Zero current bounds mask an empty layer.
        unsafe {
            encoder.setFragmentTexture_atIndex(Some(&old.texture.texture), 0);
            encoder.setFragmentTexture_atIndex(Some(current.unwrap_or(&old.texture.texture)), 1);
            encoder.setFragmentSamplerState_atIndex(Some(&self.pipelines.sampler), 3);
        }
        fullscreen(&encoder);
        encoder.endEncoding();
        profile.render_passes += 1;
        profile.canvas_pixels += (w as u64) * (h as u64);
        Ok(())
    }

    fn bind_arena(&self, encoder: &Encoder, globals: usize) {
        self.atlases.declare_reads(encoder);
        let buffer = Some(&**self.buffer);
        // Each ABI index binds the arena once. Batch-specific bindings update offsets only.
        unsafe {
            encoder.setVertexBuffer_offset_atIndex(buffer, 0, 1);
            for (slot, offset) in
                [(0, globals), (2, 0), (5, self.frame.buffers.clips), (6, 0), (7, 0), (8, self.spatial), (10, self.frame.buffers.chunks)]
            {
                encoder.setVertexBuffer_offset_atIndex(buffer, offset, slot);
            }
            for (slot, offset) in
                [(0, globals), (2, 0), (5, self.frame.buffers.clips), (6, 0), (7, 0), (8, self.spatial), (10, self.frame.buffers.chunks)]
            {
                encoder.setFragmentBuffer_offset_atIndex(buffer, offset, slot);
            }
        }
    }
}

fn pipeline(frame: &PreparedFrame, blur: &PreparedBlurTargets, draw: &Draw, core: bool) -> Pipeline {
    match (draw, core) {
        (Draw::Quad, true) => Pipeline::QuadCore,
        (Draw::Image(_), true) => Pipeline::ImageCore,
        (Draw::Quad, false) => Pipeline::Quad,
        (Draw::Image(_), false) => Pipeline::Image,
        (Draw::Cutout, false) => Pipeline::Cutout,
        (Draw::Glyph(_), false) => Pipeline::Glyph,
        (Draw::Shadow, false) => Pipeline::Shadow,
        (Draw::Layer(index), false) if frame.passes[*index].transform.is_some() => Pipeline::ProjectedLayer,
        (Draw::Layer(_), false) => Pipeline::Layer,
        (Draw::External(_), false) => Pipeline::External,
        (Draw::CustomPass(_), false) => Pipeline::CustomPass,
        (Draw::Backdrop(index), false) => match frame.glass[*index].as_ref().expect("prepared native backdrop").radius {
            0.0 => Pipeline::GlassPixel,
            _ if blur.fused(*index) => Pipeline::GlassFused,
            _ => Pipeline::GlassBlur,
        },
        _ => unreachable!("draw scheduled before encoding"),
    }
}
