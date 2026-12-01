//! Direct dynamic-rendering consumer of the shared Octara frame planner.

mod batches;
mod bindless;
mod buffers;
mod chunks;
mod commands;
mod compaction;
mod config;
mod geometry;
mod mesh;
mod output;
mod targets;

use self::{
    batches::DrawContext,
    buffers::{Buffers, Descriptors},
    chunks::ChunkPool,
    commands::{begin_pass, clear_damage, damage_area, set_globals},
    geometry::Geometry,
    targets::{Attachment, Attachments, LayerPlan, WindowTargets, area, transition, viewport},
};
use crate::{
    RenderTarget,
    atlas::Atlases,
    blur,
    custom::{BackdropChanges, BackdropFrame, BackdropSource, Backdrops, Cache, FrameTextures, Outputs},
    device::Device,
    pipeline::{DrawKind, Pipelines},
    ring::{BufferSlice, Frame},
    texture::{self, Access},
};
use ash::vk;
use octara_model::{
    capture::{PaintFallback, PaintOutcome, PaintReceipt, PaintSample},
    memory::{CacheTrim, MemoryPressure},
    paint::FrameScene,
};
use octara_render::RenderOptFlags;
use octara_render::plan::{
    CompositorSlot, DamageRect, Draw, DrawScheduler, FramePlan, FrameProfile, GlyphCache, PlannerScratch, Raster, RetainedSamples,
    SceneSnapshot, TargetInfo, atlas::AtlasHandle, bytemuck, color,
};
use std::{collections::HashMap, sync::Arc, time::Instant};

pub(crate) struct Encoder {
    device: Arc<Device>,
    descriptors: Descriptors,
    textures: Option<bindless::Table>,
    pipelines: Pipelines,
    compaction: Option<crate::pipeline::compaction::Compaction>,
    atlas: Atlases,
    atlas_handles: Vec<AtlasHandle>,
    glyphs: GlyphCache,
    chunks: octara_render::plan::ChunkPlanCache,
    chunk_pool: ChunkPool,
    planner: PlannerScratch,
    geometry: Geometry,
    layer_plan: LayerPlan,
    spare_layers: Vec<Option<Attachment>>,
    draw_scheduler: DrawScheduler,
    windows: HashMap<u64, WindowTargets>,
    canvases: Cache,
    backdrops: Backdrops,
    blur: blur::Blur,
    optimizations: RenderOptFlags,
}

pub(crate) struct Prepared {
    target: RenderTarget,
    plan: FramePlan,
    geometry: Option<Geometry>,
    layer_plan: LayerPlan,
    targets: Attachments,
    snapshot: Option<SceneSnapshot>,
    raster: Raster,
    profile: FrameProfile,
    clear: [f32; 4],
    scale: f32,
    sample: Option<PaintSample>,
    reserve_bytes: usize,
    has_atlas: bool,
    canvases: Outputs,
    external: FrameTextures,
    waits: Vec<vk::SemaphoreSubmitInfo<'static>>,
    backdrop_changes: BackdropChanges,
}

impl Prepared {
    pub(crate) fn reserve_bytes(&self) -> usize {
        self.reserve_bytes
    }

    pub(crate) fn waits(&self) -> &[vk::SemaphoreSubmitInfo<'static>] {
        &self.waits
    }
}

impl Encoder {
    pub(crate) fn prepare(
        &mut self,
        target: RenderTarget,
        list: &FrameScene,
        scale: f32,
        sample: Option<PaintSample>,
    ) -> Result<Prepared, String> {
        let start = Instant::now();
        self.chunks.bind_atlas(self.atlas.identity());
        let info = TargetInfo {
            extent: target.extent,
            scale,
            max_texture_dimension: self.device.properties().limits.max_image_dimension2_d.min(u32::from(u16::MAX)),
            copyable: target.copyable,
            encode_output: true,
        };
        self.planner.prepare(list, info, sample, &mut self.glyphs, &mut self.chunks, |handles| self.atlas.validate_handles(handles));
        let mut plan = self.planner.take_plan();
        let prepared = self.prepare_planned(target, list, scale, sample, start, &mut plan);
        if prepared.is_err() {
            self.planner.recycle_plan(plan);
        }
        prepared
    }

    fn prepare_planned(
        &mut self,
        target: RenderTarget,
        list: &FrameScene,
        scale: f32,
        sample: Option<PaintSample>,
        start: Instant,
        plan: &mut FramePlan,
    ) -> Result<Prepared, String> {
        let spatial = plan.passes.first().is_some_and(|pass| pass.spatial);
        let shadow_mesh = self.shadow_mesh();
        let window = self.windows.entry(target.surface_id).or_default();
        let mut snapshot = None;
        let mut raster = Raster::Full;
        // Author callbacks can alter retained outputs without changing the
        // authored frame scene. Keep their receipts and pixels in sync.
        if self.optimizations.contains(RenderOptFlags::PARTIAL_DAMAGE)
            && plan.requests.custom_passes.is_empty()
            && plan.requests.backdrops.is_empty()
            && plan.resources.materials.is_empty()
            && plan.resources.external_textures.is_empty()
            && !plan.passes.iter().any(|pass| pass.transition.is_some())
        {
            let next = SceneSnapshot::new(list, scale, target.extent, &mut self.glyphs, spatial, true, window.snapshot.as_ref());
            raster = Raster::for_damage(window.snapshot.as_ref().and_then(|old| next.damage_since(old)), target.extent);
            snapshot = next.can_retain().then_some(next);
        }
        let has_atlas = raster != Raster::Reuse;
        let mut profile = FrameProfile::default();
        raster.profile(&mut profile, target.extent);
        let [r, g, b, a] = list.background.convert::<color::LinearSrgb>().components;
        let clear = [r * a, g * a, b * a, a];
        let mut reserve_bytes = 0;
        if has_atlas {
            let tick = Instant::now();
            self.atlas_handles.clear();
            self.atlas_handles.extend(plan.passes.iter().flat_map(|pass| pass.retained_handles()));
            self.atlas_handles.sort_unstable_by_key(|handle| (handle.slot, handle.epoch));
            self.atlas_handles.dedup();
            let samples = self.atlas.prepare(&self.device, &plan.resources, &self.atlas_handles)?;
            profile.atlas_prepare = tick.elapsed();
            profile.atlas_bytes = samples.atlas_bytes;
            profile.atlas_upload_bytes = samples.upload_bytes;
            let packed = &mut self.geometry;
            packed.materials.prepare(plan, &mut self.pipelines, self.device.depth_format());
            let prepared = self.atlas.bindings();
            let samples = RetainedSamples { resources: &plan.resources, bindings: prepared.samples, handles: prepared.handles };
            packed.schedule(plan, &mut self.draw_scheduler, self.atlas.indices(), &mut self.chunks, &samples, &mut profile);
            profile.atlas_resident_bytes = self.atlas.resident_bytes();
            let alignment = buffers::alignment(&self.device);
            let mut geometry_bytes = buffers::reserved(&packed.instances, plan.clips.nodes(), plan.spatial.slots(), alignment);
            if self.compaction.is_some() && matches!(raster, Raster::Damage(_)) {
                geometry_bytes += compaction::reservation(alignment);
            }
            if shadow_mesh {
                geometry_bytes += mesh::Cuts::reservation(alignment);
            }
            // An unavailable author canvas can add a quad core and four fringe
            // strips. Reserve spare records for that alternate schedule.
            let extra = (plan.passes.len() * 2 + plan.requests.custom_passes.len() * 8 + plan.requests.backdrops.len() * 4) * alignment;
            reserve_bytes = match self.atlas.upload_reservation(&self.device) {
                Ok(upload) => upload + geometry_bytes + extra + alignment,
                Err(error) => {
                    self.atlas.finish_frame(false);
                    return Err(error);
                }
            };
        }
        self.layer_plan.clear();
        if has_atlas {
            window.plan_layers(plan, &self.geometry, self.optimizations, &mut self.layer_plan);
        }
        let targets =
            match window.prepare(&self.device, target.extent, &plan.bounds, has_atlas, &self.layer_plan.slots, &mut self.spare_layers) {
                Ok(targets) => targets,
                Err(error) => {
                    if has_atlas {
                        self.atlas.finish_frame(false);
                    }
                    return Err(error);
                }
            };
        profile.prepare = start.elapsed();
        let external = FrameTextures::new(&self.device, &plan.resources.external_textures);
        Ok(Prepared {
            target,
            plan: std::mem::take(plan),
            geometry: has_atlas.then(|| std::mem::take(&mut self.geometry)),
            layer_plan: std::mem::take(&mut self.layer_plan),
            targets,
            snapshot,
            raster,
            profile,
            clear,
            scale,
            sample,
            reserve_bytes,
            has_atlas,
            canvases: Outputs::default(),
            external,
            waits: Vec::new(),
            backdrop_changes: BackdropChanges::default(),
        })
    }

    pub(crate) fn record(&mut self, frame: &mut Frame<'_>, prepared: &mut Prepared) -> Result<(), String> {
        self.descriptors.begin(frame.slot());
        self.backdrops.begin(frame.slot());
        self.blur.begin(frame.slot());
        let start = Instant::now();
        if prepared.has_atlas {
            self.atlas.record_uploads(&self.device, frame)?;
            if let Some(textures) = &mut self.textures {
                textures.snapshot(frame.slot(), &self.atlas);
            }
            prepared.waits = prepared.external.acquire(frame);
            if !prepared.plan.requests.custom_passes.is_empty() {
                prepared.canvases = self.canvases.record(&self.device, frame, &mut prepared.plan, prepared.scale, &mut prepared.profile);
                if prepared.canvases.textures.iter().any(Option::is_none) {
                    let bindings = self.atlas.bindings();
                    let samples =
                        RetainedSamples { resources: &prepared.plan.resources, bindings: bindings.samples, handles: bindings.handles };
                    prepared.geometry.as_mut().expect("prepared paint geometry").schedule(
                        &prepared.plan,
                        &mut self.draw_scheduler,
                        self.atlas.indices(),
                        &mut self.chunks,
                        &samples,
                        &mut prepared.profile,
                    );
                }
            }
            self.draw_scene(frame, prepared)?;
            prepared.external.release(frame);
        }
        self.resolve_output(frame, prepared)?;
        prepared.profile.encode = start.elapsed();
        Ok(())
    }

    pub(crate) fn finish(
        &mut self,
        prepared: Prepared,
        submitted: bool,
    ) -> Result<(FrameProfile, Vec<PaintReceipt>, Option<BackdropChanges>), String> {
        let Prepared {
            target,
            mut targets,
            snapshot,
            profile,
            has_atlas,
            mut plan,
            geometry,
            layer_plan,
            mut canvases,
            sample,
            backdrop_changes,
            ..
        } = prepared;
        if has_atlas {
            self.atlas.finish_frame(submitted);
        }
        if submitted {
            self.windows.get_mut(&target.surface_id).expect("prepared Vulkan surface").settle(has_atlas, &targets, snapshot);
            self.canvases.finish(&mut canvases, sample);
        }
        let changed = (submitted && !plan.requests.backdrops.is_empty()).then_some(backdrop_changes);
        let receipts = std::mem::take(&mut plan.requests.receipts);
        self.planner.recycle_plan(plan);
        self.layer_plan = layer_plan;
        targets.layers.clear();
        self.spare_layers = targets.layers;
        if let Some(mut geometry) = geometry {
            geometry.recycle(&mut self.draw_scheduler);
            self.geometry = geometry;
        }
        Ok((profile, receipts, changed))
    }

    fn draw_scene(&mut self, frame: &mut Frame<'_>, prepared: &mut Prepared) -> Result<(), String> {
        let Prepared { target, plan, geometry, targets, profile, raster, clear, canvases, external, backdrop_changes, scale, .. } =
            prepared;
        let geometry = geometry.as_mut().expect("paint instances");
        let spatial = plan.spatial.slots();
        let (buffers, uploaded) = Buffers::upload(&self.device, frame, &geometry.instances, plan.clips.nodes(), spatial)?;
        profile.instance_upload_bytes = uploaded;
        profile.spatial_upload_bytes = size_of_val(spatial) as u64;
        geometry.upload_residents(&mut self.chunk_pool, &self.device, frame, profile)?;
        let compaction = compaction::record(self.compaction.as_ref(), geometry, spatial, raster, &self.device, frame, buffers)?;
        profile.subgroup_compacted_batches += compaction.len() as u32;
        let (mesh_cuts, cut_bytes) = mesh::Cuts::record(self.shadow_mesh(), &self.device, frame, &geometry.packets[0])?;
        profile.instance_upload_bytes += cut_bytes;
        let alignment = buffers::alignment(&self.device);
        geometry.projections.clear();
        for (pass, bounds) in plan.passes.iter().zip(&plan.bounds) {
            let projection = pass
                .projection
                .map(|index| {
                    frame.write(bytemuck::bytes_of(&CompositorSlot::projection(*plan.spatial.projection(index), bounds.rect())), alignment)
                })
                .transpose()?;
            geometry.projections.push(projection);
        }
        let sampler = self.atlas.sampler(&self.device)?;
        let depth = targets.depth.as_ref().expect("prepared painter depth");
        frame.retain(depth.texture.retain());
        let mut depth_initialized = depth.initialized;
        let device = self.device.clone();
        for (index, reads) in prepared.layer_plan.passes() {
            for &resource in reads {
                if let Some(attachment) = targets.pass(resource) {
                    attachment.record_sampling(&device, frame.command());
                }
            }
            let Some(color) = targets.pass(index) else { continue };
            let bounds = plan.bounds[index];
            let extent = color.texture.size();
            color.record_color(&device, frame);
            let clear = if index == 0 { *clear } else { [0.0; 4] };
            let damage = match raster {
                Raster::Damage(region) if index == 0 => Some(region.rectangles()),
                _ => None,
            };
            let globals = [extent[0] as f32, extent[1] as f32, bounds.origin[0] as f32, bounds.origin[1] as f32];
            let uniform = frame.write(bytemuck::bytes_of(&globals), alignment)?;
            let context = DrawContext {
                slot: frame.slot(),
                command: frame.command(),
                format: color.texture.format(),
                depth: depth.texture.format(),
                buffers,
                globals: uniform,
                projections: &geometry.projections,
                targets,
                canvases,
                external,
                spatial,
                sampler,
                compaction: &compaction,
                mesh_cuts: &mesh_cuts,
                root_packet: None,
            };
            let packets = &geometry.packets[index];
            for segment_index in 0..packets.len().max(1) {
                let packet = packets.get(segment_index);
                if segment_index != 0
                    && let Some((damage, packet)) = damage.zip(packet)
                    && !packet.intersects(damage)
                {
                    continue;
                }
                let buffers = packet.map_or(buffers, |packet| packet.buffers(buffers));
                let context = DrawContext { buffers, root_packet: (index == 0).then_some(segment_index), ..context };
                depth.record_depth(&device, frame.command(), depth_initialized);
                depth_initialized = true;
                if segment_index != 0 {
                    transition(&device, frame.command(), &color.texture, Access::COLOR_ATTACHMENT, Access::COLOR_ATTACHMENT);
                }
                let preserve = segment_index != 0 || damage.is_some();
                begin_pass(&device, context.command, color, depth, clear, preserve, false);
                set_globals(&device, &self.pipelines, context.command, &globals, buffers.header_address(), extent);
                profile.render_passes += 1;
                let rects = damage.into_iter().flatten().map(Some).chain(damage.is_none().then_some(None));
                for region in rects {
                    let scissor = region.map_or_else(|| area(extent), damage_area);
                    // SAFETY: This command is inside dynamic rendering and the
                    // damage is clipped to the attachment.
                    unsafe { device.raw().cmd_set_scissor(context.command, 0, &[scissor]) };
                    if segment_index == 0
                        && let Some(region) = region
                    {
                        clear_damage(&device, context.command, damage_area(region), clear);
                    }
                    if let Some(packet) = packet {
                        for batch in packet.batches(&geometry.batches, true) {
                            profile.draw_batches += self.draw_batch(&context, batch, true, region, &mut profile.mesh_batches)?;
                        }
                        for batch in packet.batches(&geometry.batches, false) {
                            if !matches!(batch.draw, Draw::Backdrop(_)) {
                                profile.draw_batches += self.draw_batch(&context, batch, false, region, &mut profile.mesh_batches)?;
                                profile.material_batches += u32::from(matches!(batch.draw, Draw::Material(_)));
                            }
                        }
                    }
                }
                // SAFETY: There is one matching begin for this segment.
                unsafe { device.raw().cmd_end_rendering(context.command) };
                if let Some(batch) = packet.and_then(|packet| packet.batches(&geometry.batches, false).last())
                    && let Draw::Backdrop(backdrop) = batch.draw
                {
                    debug_assert!(damage.is_none());
                    let request = &plan.requests.backdrops[backdrop];
                    let result = if let Some(filter) = request.filter() {
                        let input = blur::Input {
                            source: &color.texture,
                            origin: bounds.origin,
                            rect: request.fallback.rect,
                            filter,
                            scale: *scale,
                        };
                        self.blur
                            .record(&device, &self.pipelines, frame, input, profile)
                            .map(|texture| (texture, PaintOutcome::Rendered))
                            .map_err(|_| PaintFallback::BackdropUnavailable)
                    } else {
                        let source =
                            BackdropSource { image: color.texture.image(), format: color.texture.format(), range: color.texture.range() };
                        let backdrop_frame = BackdropFrame {
                            device: &device,
                            frame,
                            pipelines: &self.pipelines,
                            source,
                            profile,
                            changes: backdrop_changes,
                        };
                        self.backdrops
                            .record(backdrop_frame, request, plan.backdrop_inputs[backdrop])
                            .map(|output| (output.texture, output.outcome))
                    };
                    let (image, outcome) = match result {
                        Ok((texture, outcome)) => (Some(texture), outcome),
                        Err(reason) => (None, PaintOutcome::Fallback { reason }),
                    };
                    plan.requests.receipts[request.receipt].outcome = outcome;
                    let fallback = geometry.backdrop_fallbacks[backdrop];
                    if image.is_some() || fallback.is_some() {
                        transition(&device, frame.command(), &color.texture, Access::COLOR_ATTACHMENT, Access::COLOR_ATTACHMENT);
                        depth.record_depth(&device, frame.command(), true);
                        begin_pass(&device, context.command, color, depth, clear, true, true);
                        set_globals(&device, &self.pipelines, context.command, &globals, buffers.header_address(), extent);
                        // SAFETY: The full pass has an attachment-sized scissor.
                        unsafe { device.raw().cmd_set_scissor(context.command, 0, &[area(extent)]) };
                        if let Some(texture) = image {
                            frame.retain(texture.retain());
                            self.draw_range(&context, &batch.draw, batch.instances.clone(), Some(texture.view()))?;
                        } else if let Some(fallback) = fallback {
                            self.draw_range(&context, &Draw::Quad, fallback..fallback + 1, None)?;
                        }
                        profile.render_passes += 1;
                        profile.draw_batches += 1;
                        // SAFETY: The resumed pass is complete.
                        unsafe { device.raw().cmd_end_rendering(context.command) };
                    }
                }
            }
            if index != 0 {
                profile.layer_pixels += u64::from(extent[0]) * u64::from(extent[1]);
            }
            if prepared.layer_plan.finishes_root_implicitly() {
                color.record_sampling(&device, frame.command());
            }
        }
        debug_assert_eq!(targets.backing.texture.size(), target.extent);
        Ok(())
    }

    fn shadow_mesh(&self) -> bool {
        self.device.mesh.is_some() && self.optimizations.contains(RenderOptFlags::HOLLOW_MESH_SHADERS)
    }
}
