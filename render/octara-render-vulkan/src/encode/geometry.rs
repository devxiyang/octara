//! Resource resolution and painter-order scheduling shared with other backends.

use super::{
    buffers::Buffers,
    chunks::{Allocation, ChunkPool},
    targets::WORKING_FORMAT,
};
use crate::{
    blur,
    device::Device,
    pipeline::Pipelines,
    ring::{BufferSlice, Frame},
};
use ash::vk;
use octara_model::{
    capture::{PaintFallback, PaintOutcome},
    custom::{ShaderMaterial, SpirVEntry},
    geometry::Rect,
};
use octara_render::plan::{
    ChunkPlanCache, DamageRect, Draw, DrawScheduler, DrawSegment, FramePlan, FrameProfile, Instances, PacketRange, Paint, PassBounds,
    PlannedBatch, RetainedSamples, ScheduledChunk, Shape, TextureIndices, atlas::SampleBinding, fallback_draw, pass_order,
};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Geometry {
    pub(super) instances: Instances,
    pub(super) batches: Vec<PlannedBatch>,
    pub(super) packets: Vec<Vec<Packet>>,
    pub(super) backdrop_fallbacks: Vec<Option<u32>>,
    pub(super) projections: Vec<Option<BufferSlice>>,
    pub(super) materials: MaterialBindings,
    scratch: Vec<DrawSegment>,
}

pub(super) enum Packet {
    Arena(DrawSegment),
    Resident { chunk: Arc<ScheduledChunk>, storage: Option<Arc<Allocation>> },
}

impl Packet {
    pub(super) fn batches<'a>(&'a self, arena: &'a [PlannedBatch], core: bool) -> &'a [PlannedBatch] {
        let (segment, batches) = match self {
            Self::Arena(segment) => (segment, arena),
            Self::Resident { chunk, .. } => (&chunk.segment, chunk.batches.as_slice()),
        };
        &batches[if core { segment.cores.clone() } else { segment.blended.clone() }]
    }

    pub(super) fn buffers(&self, arena: Buffers) -> Buffers {
        match self {
            Self::Arena(_) => arena,
            Self::Resident { storage, .. } => storage.as_ref().expect("prepared Vulkan resident geometry").buffers(arena),
        }
    }

    pub(super) fn intersects(&self, damage: &[DamageRect]) -> bool {
        match self {
            Self::Arena(_) => true,
            Self::Resident { chunk, .. } => damage.iter().any(|rect| !chunk.bounds.intersect(&rect.rect()).is_empty()),
        }
    }
}

impl Geometry {
    pub(super) fn recycle(&mut self, draw_scheduler: &mut DrawScheduler) {
        draw_scheduler.recycle_batches(&mut self.batches);
        for pass in &mut self.packets {
            pass.clear();
        }
        self.materials.shaders.clear();
    }

    pub(super) fn schedule(
        &mut self,
        plan: &FramePlan,
        draw_scheduler: &mut DrawScheduler,
        textures: &TextureIndices,
        cache: &mut ChunkPlanCache,
        samples: &RetainedSamples<'_>,
        profile: &mut FrameProfile,
    ) {
        let Self { instances, batches, packets, backdrop_fallbacks, materials, scratch, .. } = self;
        let bindings = Bindings { plan, samples: samples.bindings, materials };
        instances.clear();
        draw_scheduler.recycle_batches(batches);
        for pass in packets.iter_mut() {
            pass.clear();
        }
        if packets.len() < plan.passes.len() {
            packets.resize_with(plan.passes.len(), Vec::new);
        }
        backdrop_fallbacks.clear();
        backdrop_fallbacks.resize(plan.requests.backdrops.len(), None);
        profile.active_instances = 0;
        profile.scheduled_chunks_reused = 0;
        profile.scheduled_chunks_built = 0;
        for index in pass_order(plan.passes.len()) {
            let pass = &plan.passes[index];
            let bounds = plan.bounds[index];
            let target = rect(bounds);
            let start = batches.len();
            for packet in pass.packet_ranges() {
                let range = match packet {
                    PacketRange::Retained(span, range) => {
                        if let Some(chunk) = span.prepare(pass, (target, &plan.clips), draw_scheduler, Some(textures), cache, samples) {
                            profile.active_instances += chunk.rank_span as usize;
                            profile.scheduled_chunks_reused += usize::from(span.is_cached());
                            profile.scheduled_chunks_built += usize::from(!span.is_cached());
                            if !chunk.batches.is_empty() {
                                packets[index].push(Packet::Resident { chunk, storage: None });
                            }
                            continue;
                        }
                        range
                    }
                    PacketRange::Arena(range) => range,
                };
                profile.active_instances += draw_scheduler.schedule_bound_range_into(
                    pass,
                    range,
                    target,
                    &plan.clips,
                    instances,
                    batches,
                    Some(textures),
                    scratch,
                    |paint, draw, emit| bindings.draw(paint, draw, emit),
                );
                packets[index].extend(scratch.drain(..).map(Packet::Arena));
            }
            for batch in &batches[start..] {
                let Draw::Backdrop(index) = batch.draw else { continue };
                let request = &plan.requests.backdrops[index];
                if request.filter().is_some()
                    && let Some(rect) = blur::sampling_rect(request.fallback.rect, bounds.origin, bounds.size)
                {
                    for draw in &instances.draws[batch.instances.start as usize..batch.instances.end as usize] {
                        instances.images[draw.payload as usize].set_canvas_sampling_rect(rect);
                    }
                }
                let depth = instances.draw_depth(batch.instances.start);
                backdrop_fallbacks[index] = Some(fallback_draw(request.fallback, target, depth, &plan.clips, instances));
            }
        }
    }

    pub(super) fn upload_residents(
        &mut self,
        pool: &mut ChunkPool,
        device: &Arc<Device>,
        frame: &mut Frame<'_>,
        profile: &mut FrameProfile,
    ) -> Result<(), String> {
        pool.collect(false);
        for packet in self.packets.iter_mut().flatten() {
            if let Packet::Resident { chunk, storage } = packet {
                let (prepared, bytes, allocations) = pool.prepare(device, frame, chunk)?;
                *storage = Some(prepared);
                profile.instance_upload_bytes += bytes;
                profile.instance_buffer_allocations += allocations;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct MaterialBindings {
    shaders: Vec<Option<ShaderMaterial>>,
}

impl MaterialBindings {
    pub(super) fn prepare(&mut self, plan: &mut FramePlan, pipelines: &mut Pipelines, depth: vk::Format) {
        self.shaders.clear();
        for request in &plan.resources.materials {
            let receipt = &mut plan.requests.receipts[request.receipt];
            let prepared = request.material.prepare_patch(|shader| {
                let Some((_, SpirVEntry::Material)) = shader.spirv_source() else {
                    return Err(PaintFallback::UnsupportedProgram);
                };
                pipelines.material(shader, WORKING_FORMAT, depth).map_err(|_| PaintFallback::PreparationFailed)?;
                Ok(shader.retain())
            });
            match prepared {
                Ok(material) => {
                    receipt.outcome = PaintOutcome::Rendered;
                    self.shaders.push(Some(material));
                }
                Err(reason) => {
                    receipt.outcome = PaintOutcome::Fallback { reason };
                    self.shaders.push(None);
                }
            }
        }
    }
}

pub(super) struct Bindings<'a> {
    pub(super) plan: &'a FramePlan,
    pub(super) samples: &'a [SampleBinding],
    pub(super) materials: &'a MaterialBindings,
}

impl Bindings<'_> {
    pub(super) fn draw(&self, paint: Paint, draw: &Draw, emit: &mut dyn FnMut(Paint, Draw)) -> bool {
        match *draw {
            Draw::Sample(index) => self.samples[index].for_each_draw(&self.plan.resources.samples[index], paint, emit),
            Draw::RequestedMaterial(index) => match &self.materials.shaders[index] {
                Some(material) => emit(paint, Draw::Material(material.retain())),
                None => emit(self.plan.resources.materials[index].fallback, Draw::Quad),
            },
            Draw::Backdrop(index) => {
                let Shape::Material { opacity, .. } = paint.shape else { unreachable!("planned backdrop geometry") };
                let mut bound = paint;
                bound.shape = Shape::CustomPass { opacity };
                emit(bound, Draw::Backdrop(index));
            }
            _ => return false,
        }
        true
    }
}

pub(super) fn rect(bounds: PassBounds) -> Rect {
    let [x, y, width, height] = bounds.rect();
    Rect::new(x, y, width, height)
}
