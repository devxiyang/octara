//! Frame-plan resource resolution and packed shader instance data.

mod bindings;
mod chunks;
mod occlusion;

pub(crate) use chunks::{ChunkPool, ChunkStorage};
pub(crate) use occlusion::ShadowCut;

use self::bindings::{Bindings, resolved_rank_span};
use super::atlas::Atlases;
use super::backdrop::Glass;
use super::custom_pass;
use super::external;
use super::pipeline::Pipelines;
use super::ring::{ALIGNMENT, Writer};
use super::shader_backdrop::ShaderBackdrop;
use super::target::WORKING_FORMAT;
use super::transition::{History, TransitionPlan};
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use octara_model::{
    capture::{PaintOutcome, PaintReceipt},
    geometry::Rect,
    image::ExternalTextureHandle,
    style::Mat4,
};
use std::{ops::Range, sync::Arc};

use octara_render::RenderOptFlags;
use octara_render::plan::atlas::{AtlasHandle, AtlasSampleScratch};
use octara_render::plan::transition::TransitionBudget;
use octara_render::plan::{
    ChunkHeader, ChunkPlanCache, ClipNode, CompositorSlot, Draw, DrawScheduler, DrawSegment, FramePlan, Instances, PacketRange, Paint,
    Pass, PassBounds, PlannedBatch, RetainedSamples, ScheduledChunk, TargetInfo, bytemuck,
};

#[derive(Default)]
pub(crate) struct PreparedFrame {
    pub(crate) passes: Vec<PreparedPass>,
    pub(crate) batches: Vec<PlannedBatch>,
    pub(crate) buffers: DrawBuffers,
    pub(crate) glass: Vec<Option<Glass>>,
    pub(crate) shader_backdrops: Vec<Option<ShaderBackdrop>>,
    pub(crate) packets: Vec<DrawPacket>,
    pub(crate) external: Vec<Option<ExternalTextureHandle>>,
    pub(crate) custom_passes: custom_pass::Outputs,
    pub(crate) receipts: Vec<PaintReceipt>,
    pub(crate) skipped_transitions: Vec<(std::sync::Weak<()>, u64)>,
    pub(crate) atlas_bytes: u64,
    pub(crate) atlas_prepare: std::time::Duration,
    pub(crate) active_instances: usize,
    pub(crate) shadow_coverage: [u64; 2],
    pub(crate) scheduled_chunks_reused: usize,
    pub(crate) scheduled_chunks_built: usize,
    pub(crate) atlas_epoch: u64,
    pub(crate) resolve_output: bool,
    pub(crate) active_transition: bool,
}

pub(crate) struct PreparedPass {
    pub(crate) bounds: PassBounds,
    pub(crate) segments: Vec<Range<usize>>,
    pub(crate) depth: MTLPixelFormat,
    pub(crate) globals: Option<usize>,
    pub(crate) transform: Option<Mat4>,
    pub(crate) transition: Option<TransitionPlan>,
    pub(crate) cache: Option<Arc<LayerContent>>,
}

impl Default for PreparedPass {
    fn default() -> Self {
        Self {
            bounds: PassBounds::default(),
            segments: Vec::new(),
            depth: MTLPixelFormat::Invalid,
            globals: None,
            transform: None,
            transition: None,
            cache: None,
        }
    }
}

/// Exact inputs of an isolated layer whose pixels have no external producers.
pub(crate) struct LayerContent {
    bounds: PassBounds,
    draws: Vec<(Paint, Draw)>,
    clips: Arc<[u8]>,
    // A repacked atlas can assign the same coordinates to different pixels.
    atlas_epoch: u64,
}

impl PartialEq for LayerContent {
    fn eq(&self, other: &Self) -> bool {
        self.bounds == other.bounds
            && self.atlas_epoch == other.atlas_epoch
            && self.clips == other.clips
            && self.draws.len() == other.draws.len()
            && self.draws.iter().zip(&other.draws).all(|((left, a), (right, b))| a == b && left.same_layer_pixels(right))
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct DrawBuffers {
    pub(crate) draws: usize,
    pub(crate) quads: usize,
    pub(crate) shadows: usize,
    pub(crate) images: usize,
    pub(crate) glyphs: usize,
    pub(crate) glyph_draws: usize,
    pub(crate) glyph_clips: usize,
    pub(crate) gradients: usize,
    pub(crate) materials: usize,
    pub(crate) clips: usize,
    pub(crate) chunks: usize,
}

pub(crate) struct ChunkDraw {
    pub(crate) plan: std::sync::Arc<ScheduledChunk>,
    pub(crate) storage: Option<ChunkStorage>,
    pub(crate) rank_base: u32,
    pub(crate) rank_count: u32,
    pub(crate) culled: bool,
    pub(crate) shadow_cuts: Vec<ShadowCut>,
}

/// A painter-ordered slice of packed instances. Both window-arena and resident
/// geometry take the same path through depth ordering and graph lowering.
pub(crate) enum DrawPacket {
    Arena(DrawSegment),
    Resident(ChunkDraw),
}

impl DrawPacket {
    pub(crate) fn resident(&self) -> Option<&ChunkDraw> {
        match self {
            Self::Resident(chunk) => Some(chunk),
            Self::Arena(_) => None,
        }
    }

    pub(crate) fn visible(&self, damage: Option<octara_render::DamageRect>) -> bool {
        self.resident().is_none_or(|chunk| !chunk.culled && damage.is_none_or(|rect| !chunk.plan.bounds.intersect(&rect.rect()).is_empty()))
    }

    pub(crate) fn batches<'a>(&'a self, frame: &'a PreparedFrame, core: bool) -> &'a [PlannedBatch] {
        let (segment, batches) = match self {
            Self::Arena(segment) => (segment, frame.batches.as_slice()),
            Self::Resident(chunk) => (&chunk.plan.segment, chunk.plan.batches.as_slice()),
        };
        &batches[if core { segment.cores.clone() } else { segment.blended.clone() }]
    }
}

#[derive(Default)]
pub(crate) struct FrameUploads {
    instances: Instances,
    clips: Vec<ClipNode>,
    pub(crate) controls: Vec<CompositorSlot>,
}

#[derive(Default)]
pub(crate) struct PrepareScratch {
    pub(crate) uploads: FrameUploads,
    atlas_hints: Vec<Option<AtlasHandle>>,
    retained_handles: Vec<AtlasHandle>,
    pub(crate) atlas_samples: AtlasSampleScratch,
    segments: Vec<DrawSegment>,
}

impl PreparedFrame {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(
        &mut self,
        scratch: &mut PrepareScratch,
        device: &ProtocolObject<dyn MTLDevice>,
        command: &ProtocolObject<dyn MTLCommandBuffer>,
        atlases: &mut Atlases,
        plan: &mut FramePlan,
        output: (MTLPixelFormat, TargetInfo, RenderOptFlags),
        pipelines: &mut Pipelines,
        transitions: &mut [Option<TransitionPlan>],
        history: &History,
        draw_scheduler: &mut DrawScheduler,
        chunk_cache: &mut ChunkPlanCache,
    ) -> Result<u64, String> {
        let FramePlan { passes, requests, clips, resources, spatial, bounds, backdrop_inputs, .. } = plan;
        let (root_format, target, optimizations) = output;
        self.glass.clear();
        self.glass.extend(
            requests
                .backdrops
                .iter()
                .map(|request| request.filter().map(|filter| Glass::new(request, filter, clips.nodes(), target.scale))),
        );
        for (request, glass) in requests.backdrops.iter().zip(&self.glass) {
            if glass.is_some() {
                requests.receipts[request.receipt].outcome = PaintOutcome::Rendered;
            }
        }
        self.shader_backdrops.clear();
        self.shader_backdrops.resize_with(self.glass.len(), || None);
        let mut backdrop_budget = TransitionBudget::default();
        let identity = atlases.identity();
        resources.atlas_hints_into(identity, &mut scratch.atlas_hints);
        scratch.retained_handles.clear();
        scratch.retained_handles.extend(passes.iter().flat_map(Pass::retained_handles));
        scratch.retained_handles.sort_unstable_by_key(|handle| (handle.slot, handle.epoch));
        scratch.retained_handles.dedup();
        let atlas_started = std::time::Instant::now();
        let (atlas_bytes, upload_bytes) = atlases.prepare_into(
            device,
            command,
            resources,
            (&scratch.atlas_hints, &scratch.retained_handles),
            &mut scratch.atlas_samples,
        )?;
        let samples = scratch.atlas_samples.bindings();
        let atlas_prepare = atlas_started.elapsed();
        resources.retain_atlas_handles(identity, scratch.atlas_samples.handles());
        self.external.clear();
        self.external.extend(resources.external_textures.iter().map(|handle| external::compatible(handle, device).then(|| handle.clone())));
        self.active_instances = 0;
        self.shadow_coverage = [0; 2];
        self.scheduled_chunks_reused = 0;
        self.scheduled_chunks_built = 0;
        self.active_transition = passes.iter().any(|pass| pass.transition.as_ref().is_some_and(|request| request.paint.progress < 1.0));
        scratch.uploads.instances.clear();
        draw_scheduler.recycle_batches(&mut self.batches);
        self.packets.clear();
        let mut layer_clips = None;
        let mut layer_paint_budget = 8_192;
        let atlas_epoch = atlases.epoch();
        let allow_cache =
            optimizations.contains(RenderOptFlags::LAYER_AND_BACKDROP_CACHE) && !spatial.has_reveals() && clips.nodes().len() <= 128;
        self.passes.resize_with(passes.len(), PreparedPass::default);
        for (index, ((pass, bounds), prepared)) in passes.iter().zip(bounds.iter().copied()).zip(&mut self.passes).enumerate() {
            let rank_span = resolved_rank_span(pass, samples, &self.external, requests)
                + pass
                    .packet_ranges()
                    .map(|packet| match packet {
                        PacketRange::Retained(span, _) => span.cached_rank_span(),
                        PacketRange::Arena(_) => 0,
                    })
                    .sum::<usize>();
            let depth = if pass.spatial { MTLPixelFormat::Invalid } else { rank_depth_format(rank_span) };
            let format = if index == 0 { root_format } else { WORKING_FORMAT };
            let mut layer_draws = (allow_cache
                && index != 0
                && (0.0..1.0).contains(&pass.opacity)
                && pass.opacity != 0.0
                && !pass.is_projected_source()
                && pass.transition.is_none()
                && rank_span <= layer_paint_budget
                && !bounds.is_empty()
                && pass.batches.iter().all(|batch| matches!(batch.draw, Draw::Quad | Draw::Shadow | Draw::Sample(_))))
            .then(|| Vec::with_capacity(rank_span));
            let mut bindings = Bindings {
                device,
                pipelines,
                resources,
                samples,
                requests,
                external: &self.external,
                glass: &self.glass,
                shader_backdrops: &mut self.shader_backdrops,
                backdrop_inputs,
                backdrop_budget: &mut backdrop_budget,
                history,
                format,
                depth,
                scale: target.scale,
            };
            let [x, y, w, h] = bounds.rect();
            let target_rect = Rect::new(x, y, w, h);
            prepared.segments.clear();
            let mut resident_start = self.packets.len();
            let mut resident_ranks = 0;
            let allow_occlusion = optimizations.contains(RenderOptFlags::PARTIAL_DAMAGE);
            let mut active = false;
            for packet in pass.packet_ranges() {
                let range = match packet {
                    PacketRange::Retained(span, range) => {
                        let inputs = RetainedSamples { resources, bindings: samples, handles: scratch.atlas_samples.handles() };
                        if let Some(plan) =
                            span.prepare(pass, (target_rect, clips), draw_scheduler, Some(atlases.indices()), chunk_cache, &inputs)
                        {
                            self.scheduled_chunks_reused += usize::from(span.is_cached());
                            self.scheduled_chunks_built += usize::from(!span.is_cached());
                            self.active_instances += plan.rank_span as usize;
                            if !plan.batches.is_empty() {
                                active = true;
                                if resident_ranks + plan.rank_span > 1 << 20 {
                                    finish_residents(
                                        &mut self.packets,
                                        resident_start,
                                        &mut prepared.segments,
                                        resident_ranks,
                                        allow_occlusion,
                                        bounds.size,
                                        &mut self.shadow_coverage,
                                    );
                                    resident_start = self.packets.len();
                                    resident_ranks = 0;
                                }
                                let rank_base = resident_ranks;
                                resident_ranks += plan.rank_span;
                                self.packets.push(DrawPacket::Resident(ChunkDraw {
                                    plan,
                                    storage: None,
                                    rank_base,
                                    rank_count: 0,
                                    culled: false,
                                    shadow_cuts: Vec::new(),
                                }));
                            }
                            continue;
                        }
                        range
                    }
                    PacketRange::Arena(range) => range,
                };
                finish_residents(
                    &mut self.packets,
                    resident_start,
                    &mut prepared.segments,
                    resident_ranks,
                    allow_occlusion,
                    bounds.size,
                    &mut self.shadow_coverage,
                );
                resident_ranks = 0;
                self.active_instances += draw_scheduler.schedule_bound_range_into(
                    pass,
                    range,
                    target_rect,
                    clips,
                    &mut scratch.uploads.instances,
                    &mut self.batches,
                    Some(atlases.indices()),
                    &mut scratch.segments,
                    |paint, draw, emit| {
                        let Some(layer) = &mut layer_draws else { return bindings.draw(paint, draw, emit) };
                        let bound = bindings.draw(paint, draw, &mut |paint, draw| {
                            layer.push((paint, draw.clone()));
                            emit(paint, draw);
                        });
                        if !bound {
                            layer.push((paint, draw.clone()));
                        }
                        bound
                    },
                );
                for segment in scratch.segments.drain(..) {
                    active |= !segment.cores.is_empty() || !segment.blended.is_empty();
                    let packet = self.packets.len();
                    self.packets.push(DrawPacket::Arena(segment));
                    prepared.segments.push(packet..packet + 1);
                }
                resident_start = self.packets.len();
            }
            finish_residents(
                &mut self.packets,
                resident_start,
                &mut prepared.segments,
                resident_ranks,
                allow_occlusion,
                bounds.size,
                &mut self.shadow_coverage,
            );
            let globals = active.then_some(0);
            let transform = pass.projection.map(|index| *spatial.projection(index));
            let cache = layer_draws.map(|draws| {
                layer_paint_budget -= draws.len();
                let clips = layer_clips.get_or_insert_with(|| Arc::<[u8]>::from(bytemuck::cast_slice(clips.nodes()))).clone();
                Arc::new(LayerContent { bounds, draws, clips, atlas_epoch })
            });
            prepared.bounds = bounds;
            prepared.depth = depth;
            prepared.globals = globals;
            prepared.transform = transform;
            prepared.transition = transitions.get_mut(index).and_then(Option::take);
            prepared.cache = cache;
        }
        self.receipts.clear();
        self.receipts.append(&mut requests.receipts);
        self.skipped_transitions.clear();
        self.skipped_transitions.append(&mut requests.skipped_transitions);
        self.atlas_bytes = atlas_bytes;
        self.atlas_prepare = atlas_prepare;
        self.atlas_epoch = atlas_epoch;
        self.resolve_output = target.encode_output;
        scratch.uploads.clips.clear();
        if self.packets.iter().any(|packet| matches!(packet, DrawPacket::Arena(_))) {
            scratch.uploads.clips.extend_from_slice(clips.nodes());
        }
        scratch.uploads.controls.clear();
        scratch.uploads.controls.extend_from_slice(spatial.slots());
        Ok(upload_bytes)
    }

    pub(crate) fn reads_root(&self) -> bool {
        self.glass.iter().flatten().any(|glass| glass.target == 0 && glass.radius > 0.0)
            || self.passes[0].segments.iter().any(|segment| {
                let Some(batch) = self.segment_batches(segment, false).next_back() else { return false };
                matches!(batch.draw, Draw::Backdrop(id) if self.shader_backdrops[id].as_ref().is_some_and(|shader| shader.prefix_region().is_some()))
            })
    }

    pub(crate) fn segment_batches(&self, segment: &Range<usize>, core: bool) -> impl DoubleEndedIterator<Item = &PlannedBatch> {
        self.packets[segment.clone()].iter().filter(|packet| packet.visible(None)).flat_map(move |packet| packet.batches(self, core))
    }

    pub(crate) fn resident_chunks(&self) -> impl DoubleEndedIterator<Item = &ChunkDraw> + Clone {
        self.packets.iter().filter_map(DrawPacket::resident)
    }

    pub(crate) fn has_resident_chunks(&self) -> bool {
        self.resident_chunks().next().is_some()
    }

    pub(crate) fn can_reuse_packets(&self) -> bool {
        !self.active_transition
            && self.receipts.is_empty()
            && self.skipped_transitions.is_empty()
            && !self.packets.is_empty()
            && self.packets.iter().all(|packet| packet.resident().is_some())
    }

    pub(crate) fn buffer_bytes(&self, uploads: &FrameUploads) -> usize {
        DrawBuffers::reservation(slices(&uploads.instances, &uploads.clips, &uploads.instances.chunk_headers))
            + self.passes.iter().filter(|pass| pass.globals.is_some()).count() * ALIGNMENT
    }

    pub(crate) fn upload_chunks(&mut self, device: &crate::target::Device, pool: &mut ChunkPool) -> Result<(u64, u32), String> {
        if !self.has_resident_chunks() {
            return Ok((0, 0));
        }
        pool.collect();
        let mut bytes = 0;
        let mut allocations = 0;
        for chunk in self.packets.iter_mut().filter_map(|packet| match packet {
            DrawPacket::Resident(chunk) => Some(chunk),
            DrawPacket::Arena(_) => None,
        }) {
            let (storage, uploaded, allocated) = pool.prepare(device, &chunk.plan)?;
            chunk.storage = storage;
            bytes += uploaded;
            allocations += allocated;
        }
        Ok((bytes, allocations))
    }

    pub(crate) fn upload(&mut self, uploads: &FrameUploads, writer: &mut Writer<'_>) -> u64 {
        let (buffers, mut bytes) = DrawBuffers::write(slices(&uploads.instances, &uploads.clips, &uploads.instances.chunk_headers), writer);
        self.buffers = buffers;
        for pass in &mut self.passes {
            if let Some(globals) = &mut pass.globals {
                let [x, y, w, h] = pass.bounds.rect();
                *globals = writer.write(bytemuck::bytes_of(&[w, h, x, y]));
                bytes += size_of::<[f32; 4]>() as u64;
            }
        }
        bytes
    }
}

fn finish_residents(
    packets: &mut [DrawPacket],
    start: usize,
    segments: &mut Vec<Range<usize>>,
    ranks: u32,
    allow_occlusion: bool,
    extent: [u32; 2],
    coverage: &mut [u64; 2],
) {
    if start == packets.len() {
        return;
    }
    let segment = start..packets.len();
    let has_shadows = packets[segment.clone()]
        .iter()
        .filter_map(DrawPacket::resident)
        .any(|chunk| chunk.plan.batches.iter().any(|batch| batch.draw == Draw::Shadow));
    let chunks = packets[segment.clone()].iter_mut().map(|packet| {
        let DrawPacket::Resident(chunk) = packet else { unreachable!("resident segment") };
        chunk.rank_count = ranks + 1;
        chunk
    });
    if allow_occlusion && has_shadows {
        let [candidate, culled] = occlusion::occlude(chunks, extent);
        coverage[0] += candidate;
        coverage[1] += culled;
    } else {
        chunks.for_each(|_| ());
    }
    segments.push(segment);
}

impl DrawBuffers {
    fn reservation(slices: [&[u8]; 11]) -> usize {
        slices.iter().map(|slice| slice.len().next_multiple_of(ALIGNMENT)).sum()
    }

    fn write(slices: [&[u8]; 11], writer: &mut Writer<'_>) -> (Self, u64) {
        let [draws, quads, shadows, images, glyphs, glyph_draws, glyph_clips, gradients, materials, clips, chunks] =
            slices.map(|bytes| writer.write(bytes));
        let buffers = Self { draws, quads, shadows, images, glyphs, glyph_draws, glyph_clips, gradients, materials, clips, chunks };
        (buffers, slices.iter().map(|slice| slice.len() as u64).sum())
    }
}

fn slices<'a>(instances: &'a Instances, clips: &'a [ClipNode], headers: &'a [ChunkHeader]) -> [&'a [u8]; 11] {
    [
        bytemuck::cast_slice(&instances.draws),
        bytemuck::cast_slice(&instances.quads),
        bytemuck::cast_slice(&instances.shadows),
        bytemuck::cast_slice(&instances.images),
        bytemuck::cast_slice(&instances.glyphs),
        bytemuck::cast_slice(&instances.glyph_draws),
        bytemuck::cast_slice(&instances.glyph_clips),
        bytemuck::cast_slice(&instances.gradients),
        bytemuck::cast_slice(&instances.materials),
        bytemuck::cast_slice(clips),
        bytemuck::cast_slice(headers),
    ]
}

pub(crate) fn rank_depth_format(rank_span: usize) -> MTLPixelFormat {
    // A 16-bit attachment must distinguish all ranks, including the zero clear value.
    if rank_span == 0 {
        MTLPixelFormat::Invalid
    } else if rank_span < u16::MAX as usize && !cfg!(target_abi = "sim") {
        MTLPixelFormat::Depth16Unorm
    } else {
        MTLPixelFormat::Depth32Float
    }
}
