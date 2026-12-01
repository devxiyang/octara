//! Immutable primitive spans and the packet ranges they occupy in a planned pass.

use super::atlas::{AtlasHandle, SampleBinding};
use super::{
    ChunkPlanCache, ClipNode, ClipStack, Draw, DrawScheduler, DrawSegment, Instances, Pass, ResourcePlan, ScheduledChunk, TargetInfo,
    TextureIndices,
};
use octara_model::geometry::{Rect, Size};
use octara_model::paint::{ChunkId, Part, PlacedItem, PlacedPrimitives, SpatialId};
use smallvec::SmallVec;
use std::{
    ops::Range,
    sync::{Arc, Weak},
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct SpanKey {
    chunk: ChunkId,
    revision: u64,
    first: usize,
    offset: [u32; 2],
    fade: u32,
    extent: [u32; 2],
    viewport: [u32; 2],
    scale: u32,
    limit: u32,
    clip_bounds: Option<[u32; 4]>,
    clip_chain: SmallVec<[[u32; 12]; 4]>,
}

#[cfg(test)]
impl SpanKey {
    pub(super) fn test_key(chunk: ChunkId) -> Self {
        Self {
            chunk,
            revision: 0,
            first: 0,
            offset: [0; 2],
            fade: 0,
            extent: [0; 2],
            viewport: [0; 2],
            scale: 0,
            limit: 0,
            clip_bounds: None,
            clip_chain: SmallVec::new(),
        }
    }
}

/// The painter position of reusable geometry, including the inputs needed for a dirty rebuild.
pub struct RetainedSpan {
    key: SpanKey,
    allocation: Weak<[Part]>,
    space: SpatialId,
    clip_head: u32,
    paints: Range<usize>,
    samples: Range<usize>,
    cached: Option<Arc<ScheduledChunk>>,
    drawing_count: usize,
}

impl RetainedSpan {
    pub(crate) fn begin(
        first: PlacedPrimitives<'_>,
        clips: &ClipStack,
        (target, viewport): (TargetInfo, Size),
        pass: &Pass,
        resources: &ResourcePlan,
    ) -> Option<Self> {
        let address = first.part_address();
        let first = first.first();
        let chunk = first.chunk?;
        let clip = clips.current();
        // Keep exact clip content in the key since sibling edits can change the
        // clip at the same index. Deep clip chains are scheduled in the arena.
        let mut head = clip.head;
        let mut chain = SmallVec::<[[u32; 12]; 4]>::new();
        while head != 0 {
            if chain.len() == chain.inline_size() {
                return None;
            }
            let mut node = clips.nodes()[head as usize - 1];
            head = node.parent();
            // A resident packet owns its clip indices. Renumbering in the
            // current frame does not change the geometry of this clip chain.
            node.parent = 0;
            chain.push(bytemuck::cast(node));
        }
        Some(Self {
            key: SpanKey {
                chunk: chunk.id,
                revision: chunk.content_rev,
                first: address,
                offset: [first.spatial_offset_px.x.to_bits(), first.spatial_offset_px.y.to_bits()],
                fade: first.fade.to_bits(),
                extent: target.extent,
                viewport: [viewport.width.to_bits(), viewport.height.to_bits()],
                scale: target.scale.to_bits(),
                limit: target.max_texture_dimension,
                clip_bounds: clip.bounds.map(|rect| [rect.x, rect.y, rect.w, rect.h].map(f32::to_bits)),
                clip_chain: chain,
            },
            allocation: Arc::downgrade(&chunk.parts),
            space: first.spatial_id,
            clip_head: clip.head,
            paints: pass.paints.len()..pass.paints.len(),
            samples: resources.samples.len()..resources.samples.len(),
            cached: None,
            drawing_count: 0,
        })
    }

    pub(crate) fn matches(&self, next: PlacedItem<'_>) -> bool {
        next.chunk.is_some_and(|chunk| chunk.id == self.key.chunk && std::ptr::eq(self.allocation.as_ptr(), Arc::as_ptr(&chunk.parts)))
            && self.space == next.spatial_id
            && self.key.offset == [next.spatial_offset_px.x.to_bits(), next.spatial_offset_px.y.to_bits()]
    }

    pub(crate) fn lookup(&mut self, cache: &mut ChunkPlanCache, validate: &mut dyn FnMut(&[AtlasHandle]) -> bool) -> usize {
        self.cached = cache.scheduled(&self.key, &self.allocation).filter(|chunk| validate(&chunk.handles));
        self.cached.as_ref().map_or(0, |chunk| chunk.drawing_count)
    }

    pub(crate) fn finish(mut self, pass: &mut Pass, resources: &ResourcePlan, drawing_count: usize) {
        self.paints.end = pass.paints.len();
        self.samples.end = resources.samples.len();
        if self.cached.is_some() || !self.paints.is_empty() {
            self.drawing_count = drawing_count;
            pass.retained.push(self);
        }
    }

    pub fn prepare(
        &self,
        pass: &Pass,
        (target, clips): (Rect, &ClipStack),
        scheduler: &mut DrawScheduler,
        textures: Option<&TextureIndices>,
        cache: &mut ChunkPlanCache,
        samples: &RetainedSamples<'_>,
    ) -> Option<Arc<ScheduledChunk>> {
        if let Some(chunk) = &self.cached {
            return Some(chunk.clone());
        }
        let bound = samples.bindings.get(self.samples.clone())?;
        // Reserve one depth segment per resident packet. Large spans use the
        // normal bounded segmentation of the same packed scheduler.
        let upper_rank = self.paints.len() + bound.iter().map(SampleBinding::draw_count).sum::<usize>();
        if upper_rank > super::schedule::MAX_DEPTH_STEPS {
            return None;
        }
        let mut instances = Instances::default();
        let mut batches = Vec::new();
        let mut segments = Vec::new();
        let rank_span = scheduler.schedule_bound_range_into(
            pass,
            self.paints.clone(),
            target,
            clips,
            &mut instances,
            &mut batches,
            textures,
            &mut segments,
            |paint, draw, emit| {
                let Draw::Sample(index) = *draw else { return false };
                samples.bindings[index].for_each_draw(&samples.resources.samples[index], paint, emit);
                true
            },
        );
        let segment = segments.pop().unwrap_or(DrawSegment { cores: 0..0, blended: 0..0 });
        debug_assert!(segments.is_empty());
        let source_handles = &samples.handles[self.samples.clone()];
        let mut handles: Vec<_> = source_handles.iter().flatten().copied().collect();
        handles.sort_unstable_by_key(|handle| (handle.slot, handle.epoch));
        handles.dedup();
        let packed_clips: Vec<ClipNode> = clips.nodes()[..self.clip_head as usize].to_vec();
        let mut chunk = ScheduledChunk::new(instances, packed_clips, batches, segment, handles, rank_span as u32);
        chunk.drawing_count = self.drawing_count;
        let chunk = Arc::new(chunk);
        if source_handles.iter().all(Option::is_some) {
            cache.retain_schedule(self.key.clone(), self.allocation.clone(), chunk.clone());
        }
        Some(chunk)
    }

    pub fn cached_rank_span(&self) -> usize {
        self.cached.as_ref().map_or(0, |chunk| chunk.rank_span as usize)
    }

    pub fn is_cached(&self) -> bool {
        self.cached.is_some()
    }
}

/// Atlas inputs used by the shared resident packet scheduler.
pub struct RetainedSamples<'a> {
    pub resources: &'a ResourcePlan,
    pub bindings: &'a [SampleBinding],
    pub handles: &'a [Option<AtlasHandle>],
}

pub enum PacketRange<'a> {
    Arena(Range<usize>),
    Retained(&'a RetainedSpan, Range<usize>),
}

impl Pass {
    /// The planned painter stream, alternating arena work and independently retained spans.
    pub fn packet_ranges(&self) -> impl Iterator<Item = PacketRange<'_>> {
        let mut spans = self.retained.iter().peekable();
        let mut start = 0;
        std::iter::from_fn(move || {
            if let Some(span) = spans.peek() {
                if start < span.paints.start {
                    let range = start..span.paints.start;
                    start = range.end;
                    return Some(PacketRange::Arena(range));
                }
                let span = spans.next().expect("peeked retained span");
                start = span.paints.end;
                Some(PacketRange::Retained(span, span.paints.clone()))
            } else if start < self.paints.len() {
                let range = start..self.paints.len();
                start = range.end;
                Some(PacketRange::Arena(range))
            } else {
                None
            }
        })
    }

    /// All immutable atlas handles used by cached packets in this pass.
    pub fn retained_handles(&self) -> impl Iterator<Item = AtlasHandle> + '_ {
        self.retained.iter().filter_map(|span| span.cached.as_ref()).flat_map(|chunk| chunk.handles.iter().copied())
    }
}
