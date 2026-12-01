//! Selects scheduling passes and retains their scratch across frames.

use super::*;
use crate::RenderOptFlags;

/// Retains draw compaction scratch across frames on one renderer.
#[derive(Default)]
pub struct DrawScheduler {
    compactor: DrawCompactor,
    inputs: Vec<SegmentInput>,
    bindings: Vec<BoundPaint>,
    segment: SegmentScratch,
    mesh: bool,
    optimizations: RenderOptFlags,
}

impl DrawScheduler {
    /// Reclaims batch bounds and spatial spans after a backend has recorded its draws.
    pub fn recycle_batches(&mut self, batches: &mut Vec<PlannedBatch>) {
        for batch in batches.iter_mut() {
            batch.reset(Draw::Quad, 0);
        }
        self.segment.spare_batches.append(batches);
    }

    /// Enables the alternate scheduling for native mesh pipelines.
    #[doc(hidden)]
    pub fn with_mesh_shaders(mesh: bool) -> Self {
        Self::with_optimizations(mesh, RenderOptFlags::ALL)
    }

    /// Selects optional scheduling passes and supplies the device mesh capability.
    pub fn with_optimizations(mesh: bool, optimizations: RenderOptFlags) -> Self {
        Self { mesh: mesh && optimizations.contains(RenderOptFlags::HOLLOW_MESH_SHADERS), optimizations, ..Self::default() }
    }

    /// Binds resource draws as they enter the next painter segment. A binding
    /// can suppress a draw, replace it, or emit multiple draws for atlas tiles.
    /// Return `false` to schedule the original draw.
    #[allow(clippy::too_many_arguments)]
    pub fn schedule_bound_into(
        &mut self,
        pass: &Pass,
        target: Rect,
        clips: &ClipStack,
        instances: &mut Instances,
        batches: &mut Vec<PlannedBatch>,
        textures: Option<&TextureIndices>,
        segments: &mut Vec<DrawSegment>,
        bind: impl FnMut(Paint, &Draw, &mut dyn FnMut(Paint, Draw)) -> bool,
    ) -> usize {
        self.schedule_bound_range_into(pass, 0..pass.paints.len(), target, clips, instances, batches, textures, segments, bind)
    }

    /// Packs a contiguous painter-order span in the pass's raster context.
    /// Returns the number of painter ranks after expanding resource bindings.
    #[allow(clippy::too_many_arguments)]
    pub fn schedule_bound_range_into(
        &mut self,
        pass: &Pass,
        range: Range<usize>,
        target: Rect,
        clips: &ClipStack,
        instances: &mut Instances,
        batches: &mut Vec<PlannedBatch>,
        textures: Option<&TextureIndices>,
        segments: &mut Vec<DrawSegment>,
        mut bind: impl FnMut(Paint, &Draw, &mut dyn FnMut(Paint, Draw)) -> bool,
    ) -> usize {
        let compact = self.optimizations.contains(RenderOptFlags::BINDLESS_COMPACTION);
        let split_cores = self.optimizations.contains(RenderOptFlags::PARTIAL_DAMAGE) && !pass.is_projected_source();
        let textures = textures.filter(|_| compact);
        let Self { inputs, bindings, compactor, segment: scratch, mesh, .. } = self;
        segments.clear();
        let mut ranks = 0;
        let mut flush = |inputs: &mut Vec<SegmentInput>, bindings: &mut Vec<BoundPaint>| {
            if inputs.is_empty() {
                return;
            }
            ranks += inputs.len();
            let segment = Segment {
                draws: SegmentDraws { pass, inputs, bindings },
                target,
                clips,
                primitives: &pass.primitives,
                textures,
                mesh: *mesh,
            };
            let compactor = compact.then_some(&mut *compactor);
            segments.push(if pass.spatial {
                segment.schedule_spatial(compactor, instances, batches, scratch)
            } else {
                segment.schedule(compactor, instances, batches, split_cores, scratch)
            });
            inputs.clear();
            bindings.clear();
        };
        let first = pass.batches.partition_point(|batch| batch.instances.end <= range.start);
        for (index, batch) in pass.batches.iter().enumerate().skip(first).take_while(|(_, batch)| batch.instances.start < range.end) {
            let start = batch.instances.start.max(range.start);
            let end = batch.instances.end.min(range.end);
            for (relative, &paint) in pass.paints[start..end].iter().enumerate() {
                let handled = bind(paint, &batch.draw, &mut |mut bound, draw| {
                    bound.chunk = bound.chunk.or(paint.chunk);
                    let backdrop = matches!(draw, Draw::Backdrop(_));
                    inputs.push(SegmentInput::Bound(bindings.len()));
                    bindings.push(BoundPaint { paint: bound, draw });
                    if backdrop || inputs.len() == MAX_DEPTH_STEPS {
                        flush(inputs, bindings);
                    }
                });
                if !handled {
                    inputs.push(SegmentInput::Original { paint: start + relative, batch: index });
                    if matches!(batch.draw, Draw::Backdrop(_)) || inputs.len() == MAX_DEPTH_STEPS {
                        flush(inputs, bindings);
                    }
                }
            }
        }
        flush(inputs, bindings);
        scratch.order.release_draws();
        ranks
    }
}
