//! Persistent paint nodes, ordered child spans, and spatially scoped emission.

use super::drawing::Element;
use super::storage::{PaintStorage, SamplePools};
use super::tracks::Timing;
use octara_model::geometry::{Rect, Vec2};
use octara_model::identity::EntityMap;
use octara_model::motion::{TextRevealSample, TextRevealTrack, Track, TranslationTrack};
use octara_model::paint::{ChunkId, ChunkRef, Item, PaintChunk, Part, ScrollPlacements, SnapshotPool};
use octara_model::paint::{SpatialId, SpatialPart};
use octara_model::theme::Color;
use octara_tree::DirtyBitmap;
use octara_tree::{ExitTicket, NodeId};
use smallvec::SmallVec;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

mod children;
mod exit;

use children::SpanContent;
pub(super) use children::{ChildList, ChildPaint, ChildSpan, SlotPlacement};
pub(super) use exit::{ExitGhost, ExitScope};

/// The incoming spatial scopes of a box, independent of its physical paint parent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Scope {
    pub clip: Option<NodeId>,
    pub scroll: Option<NodeId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpanScope {
    Empty,
    Shared(Scope),
    Mixed,
}

impl SpanScope {
    fn combine(self, other: Self) -> Self {
        match (self, other) {
            (Self::Empty, scope) | (scope, Self::Empty) => scope,
            (left, right) if left == right => left,
            _ => Self::Mixed,
        }
    }

    fn fits(self, scope: Scope) -> bool {
        self == Self::Empty || self == Self::Shared(scope)
    }
}

#[derive(Debug)]
pub(super) struct PaintNode {
    pub element: Option<Arc<Element>>,
    pub translates: bool,
    pub compositor_translation: Option<TranslationTrack>,
    pub children: ChildList,
    pub scope: Scope,
    ghost: Option<Arc<ExitGhost>>,
    settled: Option<ChunkRef>,
    coverage: Option<Rect>,
    pub(super) timing: Timing,
    resolves_scopes: bool,
    contains_native: bool,
    has_reveals: bool,
    pub(super) has_projected_layers: bool,
}

#[derive(Default)]
pub(crate) struct SampleWork {
    pub nodes: u64,
    pub spans: u64,
}

pub(super) struct SceneSample<const COUNT: bool> {
    pub(super) time: f64,
    pub(super) work: SampleWork,
}

impl PaintNode {
    pub(super) fn settled(&self) -> Option<&ChunkRef> {
        self.settled.as_ref()
    }

    pub(super) fn own_chunk(&self) -> Option<&ChunkRef> {
        self.element.as_ref()?.settled_own.as_ref()
    }

    pub(super) fn contains_native(&self) -> bool {
        self.contains_native
    }

    pub(super) fn element(
        element: Arc<Element>,
        children: ChildList,
        translates: bool,
        previous: Option<&Self>,
        storage: &mut PaintStorage,
    ) -> Self {
        let scope = element.scope;
        let has_reveals = element.reveal.is_some() || children.root.as_ref().is_some_and(|children| children.has_reveals);
        let resolves_scopes = children.root.as_ref().is_some_and(|children| !children.scope.fits(element.child_scope()));
        // Use the same native markers as transition fallback. Snapshots and external textures are ordinary draws.
        let contains_native = children.root.as_ref().is_some_and(|children| children.contains_native)
            || element.own[element.content_start..].iter().any(|item| matches!(item, Item::Native { .. }));
        let child_timing = children.root.as_ref().map_or_else(Timing::default, |children| children.timing);
        let motion_until = element.motion.as_ref().filter(|_| !translates).and_then(|track| track.rest_at());
        // Use the existing spatial slot when the whole subtree can share a retained
        // coordinate plane. Complex scopes keep the general transform projection.
        let compositor_translation = element.visual.translation.filter(|_| {
            !resolves_scopes
                && !contains_native
                && !element.scroll
                && element.caret.is_none()
                && element.visual.transform.is_none()
                && motion_until.is_none()
                && child_timing == Timing::default()
                && !children.root.as_ref().is_some_and(|children| children.has_projected_layers)
        });
        let has_projected_layers = element.projects_transform(contains_native)
            || (!contains_native && compositor_translation.is_none() && element.visual.translation.is_some())
            || (!translates && element.flip_at(0.0, contains_native).is_some())
            || children.root.as_ref().is_some_and(|children| children.has_projected_layers);
        let mut timing = Timing {
            motion_until: motion_until
                .into_iter()
                .chain(
                    element
                        .visual
                        .translation
                        .filter(|_| compositor_translation.is_none() && !contains_native)
                        .and_then(|track| track.distance.rest_at(0.0)),
                )
                .reduce(f64::max),
            spring_until: element.motion.as_ref().and_then(|motion| motion.spring_rest_at()),
            blink_start: element.caret.as_ref().map(|&(_, start)| start),
        };
        let parts = &mut storage.part_scratch;
        parts.clear();
        if !resolves_scopes {
            element.emit(
                f64::INFINITY,
                contains_native,
                compositor_translation.is_some(),
                |output| {
                    if let Some(children) = &children.root {
                        append_chunk(children.settled.as_ref(), output);
                    }
                },
                parts,
            );
        }
        // A transparent target can still have visible children while its opacity animates.
        timing = timing.combine(child_timing);
        let child_coverage = children.root.as_ref().map_or(Some(Rect::default()), |children| children.coverage);
        let coverage = if translates || element.flip_at(0.0, contains_native).is_some() {
            None
        } else {
            element.coverage(child_coverage, contains_native)
        };
        let prior = previous.and_then(|node| node.settled.as_ref());
        let settled = (!parts.is_empty()).then(|| {
            let parts = storage.parts.store_slice(parts.drain(..));
            let chunk = retained_chunk(parts, coverage, prior, Some(&mut storage.chunks));
            if translates || compositor_translation.is_some() {
                chunk.attached(ScrollPlacements::spatial_id(element.source), element.source)
            } else {
                chunk
            }
        });
        Self {
            element: Some(element),
            translates,
            compositor_translation,
            ghost: None,
            children,
            scope,
            settled,
            coverage,
            timing,
            resolves_scopes,
            contains_native,
            has_reveals,
            has_projected_layers,
        }
    }

    pub(super) fn ghost(
        ghost: Option<Arc<ExitGhost>>,
        children: ChildList,
        scope: Scope,
        previous: Option<&Self>,
        storage: &mut PaintStorage,
    ) -> Self {
        let mut timing = Timing { motion_until: ghost.as_ref().and_then(|ghost| ghost.opacity.rest_at(0.0)), ..Timing::default() };
        let child = children.root.as_deref();
        if let Some(child) = child {
            timing = timing.combine(child.timing);
        }
        let coverage = child.map_or(Some(Rect::default()), |child| child.coverage);
        let settled = child.and_then(|child| child.settled.as_ref()).map(|chunk| {
            let prior = previous.and_then(|node| node.settled.as_ref());
            let parts = storage.parts.store_slice([Part::Chunk(chunk.clone())].into_iter());
            retained_chunk(parts, coverage, prior, Some(&mut storage.chunks))
        });
        let resolves_scopes = children.root.as_ref().is_some_and(|children| !children.scope.fits(scope));
        // Frozen exit paint has its native cutouts disabled.
        let contains_native = children.root.as_ref().is_some_and(|children| children.contains_native);
        let has_reveals = children.root.as_ref().is_some_and(|children| children.has_reveals);
        let has_projected_layers = children.root.as_ref().is_some_and(|children| children.has_projected_layers);
        Self {
            element: None,
            translates: false,
            compositor_translation: None,
            ghost,
            children,
            scope,
            settled,
            coverage,
            timing,
            resolves_scopes,
            contains_native,
            has_reveals,
            has_projected_layers,
        }
    }

    pub(super) fn settled_chunks(&self, storage: &mut PaintStorage) -> Arc<[ChunkRef]> {
        if !self.resolves_scopes {
            return storage.manifests.store_slice(self.settled.iter().cloned());
        }
        let mut sample = SceneSample::<false> { time: f64::INFINITY, work: SampleWork::default() };
        self.sample_chunks(&mut sample, &mut Vec::new(), None)
    }

    pub(super) fn sample_chunks<const COUNT: bool>(
        &self,
        sample: &mut SceneSample<COUNT>,
        output: &mut Vec<Part>,
        pools: Option<&mut SamplePools>,
    ) -> Arc<[ChunkRef]> {
        output.clear();
        if self.resolves_scopes {
            let mut scopes = ScopedPaint { ancestors: SmallVec::new(), ancestor_start: 0, last_run: 0, independent: None };
            scopes.node(self, sample, output);
        } else {
            self.emit(sample, output);
        }
        chunk_manifest(output, pools)
    }

    pub(super) fn collect_reveals(&self, output: &mut Vec<(NodeId, TextRevealTrack, Option<Color>)>) {
        if !self.has_reveals {
            return;
        }
        if let Some(element) = &self.element
            && let Some(track) = element.reveal
        {
            output.push((element.source, track, element.reveal_tint));
        }
        if let Some(children) = &self.children.root {
            children.collect_reveals(output);
        }
    }

    pub(super) fn flip_clips(&self, time: f64, clips: &mut DirtyBitmap) {
        if !self.has_projected_layers {
            return;
        }
        if let Some(element) = &self.element
            && element.flip_at(time, self.contains_native).is_some_and(|sample| sample.clip.is_some())
        {
            clips.insert(element.source);
        }
        if let Some(children) = &self.children.root {
            children.flip_clips(time, clips);
        }
    }

    fn emit<const COUNT: bool>(&self, sample: &mut SceneSample<COUNT>, output: &mut Vec<Part>) {
        if !self.timing.timed_at(sample.time) {
            append_chunk(self.settled.as_ref(), output);
            return;
        }
        if COUNT {
            sample.work.nodes += 1;
        }
        if let Some(ghost) = &self.ghost {
            ghost.emit(sample.time, output);
        }
        if let Some(element) = &self.element {
            element.emit(
                sample.time,
                self.contains_native,
                self.compositor_translation.is_some(),
                |output| {
                    if let Some(children) = &self.children.root {
                        children.emit(sample, output);
                    }
                },
                output,
            );
        } else if let Some(children) = &self.children.root {
            children.emit(sample, output);
        }
    }

    fn emit_for_exit(&self, time: f64, independent: &DirtyBitmap, output: &mut Vec<Part>) {
        if let Some(element) = &self.element {
            element.emit(
                time,
                self.contains_native,
                false,
                |output| {
                    if let Some(children) = &self.children.root {
                        children.emit_for_exit(time, independent, output);
                    }
                },
                output,
            );
        }
    }
}

struct ScopeEntry<'a> {
    element: &'a Element,
    clip: Option<Item>,
}

struct ScopedPaint<'a> {
    ancestors: SmallVec<[ScopeEntry<'a>; 8]>,
    ancestor_start: usize,
    last_run: u32,
    independent: Option<&'a DirtyBitmap>,
}

impl<'a> ScopedPaint<'a> {
    fn node<const COUNT: bool>(&mut self, node: &'a PaintNode, sample: &mut SceneSample<COUNT>, output: &mut Vec<Part>) {
        if !node.resolves_scopes {
            let independent = self.independent;
            self.place(
                node.scope,
                |parts| {
                    if let Some(independent) = independent {
                        node.emit_for_exit(sample.time, independent, parts);
                    } else {
                        node.emit(sample, parts);
                    }
                },
                output,
            );
            return;
        }
        if COUNT {
            sample.work.nodes += 1;
        }
        if let Some(element) = &node.element {
            if element.projects_transform(node.contains_native)
                || element.translation_at(sample.time, node.contains_native).is_some()
                || element.flip_at(sample.time, node.contains_native).is_some()
            {
                // The incoming clip applies in the destination plane, and the incoming scroll
                // moves the pivot along with the entire layer. Descendant scopes are local.
                let start = std::mem::replace(&mut self.ancestor_start, self.ancestors.len());
                let mut parts = Vec::new();
                self.element(node, element, sample, &mut parts);
                self.ancestor_start = start;
                self.place(element.scope, |output| *output = parts, output);
            } else {
                self.element(node, element, sample, output);
            }
        } else {
            if let Some(ghost) = node.ghost.as_ref().filter(|_| self.independent.is_none()) {
                self.place(node.scope, |parts| ghost.emit(sample.time, parts), output);
            }
            if let Some(children) = &node.children.root {
                self.children(children, sample, output);
            }
        }
    }

    fn element<const COUNT: bool>(
        &mut self,
        node: &'a PaintNode,
        element: &'a Element,
        sample: &mut SceneSample<COUNT>,
        output: &mut Vec<Part>,
    ) {
        element.emit_layer(
            sample.time,
            node.contains_native,
            false,
            |bounds, visual, output| {
                self.place(element.scope, |parts| element.emit_own(sample.time, bounds, visual, parts), output);
                let clip = element.sampled_clip(bounds, visual);
                self.ancestors.push(ScopeEntry { element, clip: clip.clone() });
                if let Some(children) = &node.children.root {
                    self.children(children, sample, output);
                }
                self.ancestors.pop();
                if element.scroll {
                    self.place(
                        element.scope,
                        |output| {
                            let clipped = push_clip(clip, output);
                            output.push(element.scroll_content(bounds, Arc::from([])));
                            pop_clip(clipped, output);
                        },
                        output,
                    );
                }
            },
            output,
        );
    }

    fn children<const COUNT: bool>(&mut self, span: &'a ChildSpan, sample: &mut SceneSample<COUNT>, output: &mut Vec<Part>) {
        let independent = self.independent;
        match span.scope {
            SpanScope::Empty => {}
            SpanScope::Shared(scope) => self.place(
                scope,
                |parts| {
                    if let Some(independent) = independent {
                        span.emit_for_exit(sample.time, independent, parts);
                    } else {
                        span.emit(sample, parts);
                    }
                },
                output,
            ),
            SpanScope::Mixed => {
                if COUNT {
                    sample.work.spans += 1;
                }
                match &span.content {
                    SpanContent::Leaf(child) => {
                        let node = child.node.as_deref().expect("mixed branch has a child");
                        if independent
                            .is_none_or(|independent| node.element.as_ref().is_some_and(|element| !independent.contains(&element.source)))
                        {
                            if let Some(placement) = child.placement {
                                // Slot containment keeps internal scopes inside the slot's coordinate plane.
                                let start = std::mem::replace(&mut self.ancestor_start, self.ancestors.len());
                                let mut parts = Vec::new();
                                self.node(node, sample, &mut parts);
                                self.ancestor_start = start;
                                self.place(
                                    node.scope,
                                    |output| {
                                        if !parts.is_empty() {
                                            output.push(Part::Chunk(placement.apply(ChunkRef::new(parts.into()))));
                                        }
                                    },
                                    output,
                                );
                            } else {
                                self.node(node, sample, output);
                            }
                        }
                    }
                    SpanContent::Branch(left, right) => {
                        self.children(left, sample, output);
                        self.children(right, sample, output);
                    }
                }
            }
        }
    }

    fn place(&mut self, mut scope: Scope, emit: impl FnOnce(&mut Vec<Part>), output: &mut Vec<Part>) {
        let mut parts = Vec::new();
        emit(&mut parts);
        if parts.is_empty() {
            return;
        }
        for (index, entry) in self.ancestors.iter().enumerate().skip(self.ancestor_start).rev() {
            let source = entry.element.source;
            let (clips, scrolls) = entry.element.take_scope(&mut scope);
            if scrolls {
                // A scrollport may occur in several paint runs around an escaping child.
                // Only the original scrollport emits bars. Each run needs its own spatial slot.
                self.last_run = self.last_run.checked_add(1).expect("paint run capacity");
                parts = vec![Part::Chunk(ChunkRef::new(parts.into()).attached(SpatialId::Run(self.last_run), source))];
            }
            if (clips || self.independent.is_none() && (index == 0 || entry.element.overlay_root))
                && let Some(clip) = &entry.clip
            {
                parts.insert(0, Part::item(clip.clone()));
                parts.push(Part::item(Item::PopClip));
            }
        }
        output.extend(parts);
    }
}

pub(super) fn push_clip(clip: Option<Item>, output: &mut Vec<Part>) -> bool {
    if let Some(clip) = clip {
        output.push(Part::item(clip));
        true
    } else {
        false
    }
}

pub(super) fn pop_clip(clipped: bool, output: &mut Vec<Part>) {
    if clipped {
        output.push(Part::item(Item::PopClip));
    }
}

pub(super) fn union(a: Rect, b: Rect) -> Rect {
    if a.is_empty() {
        return b;
    }
    if b.is_empty() {
        return a;
    }
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    Rect::new(x, y, a.right().max(b.right()) - x, a.bottom().max(b.bottom()) - y)
}

pub(super) fn retained_chunk(
    parts: Arc<[Part]>,
    coverage: Option<Rect>,
    previous: Option<&ChunkRef>,
    pool: Option<&mut SnapshotPool<PaintChunk>>,
) -> ChunkRef {
    // A rolled-back projection and its retry can both descend from the same revision.
    static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);
    let (id, revision) = match previous {
        Some(previous) => (previous.chunk.id, NEXT_REVISION.fetch_add(1, Ordering::Relaxed)),
        None => (ChunkId::new(), 0),
    };
    let chunk = PaintChunk::from_parts(id, revision, parts);
    let mut chunk = ChunkRef::from_chunk(match pool {
        Some(pool) => pool.store(chunk),
        None => Arc::new(chunk),
    });
    chunk.bounds = coverage;
    chunk
}

fn append_chunk(chunk: Option<&ChunkRef>, output: &mut Vec<Part>) {
    if let Some(chunk) = chunk {
        output.push(Part::Chunk(chunk.clone()));
    }
}

fn chunk_manifest(parts: &mut Vec<Part>, pools: Option<&mut SamplePools>) -> Arc<[ChunkRef]> {
    if parts.iter().all(|part| matches!(part, Part::Chunk(_))) {
        let chunks = parts.drain(..).map(|part| match part {
            Part::Chunk(chunk) => chunk,
            _ => unreachable!("manifest only contains chunk references"),
        });
        if let Some(pools) = pools { pools.manifests.store_slice(chunks) } else { chunks.collect() }
    } else if let Some(pools) = pools {
        let parts = pools.parts.store_slice(parts.drain(..));
        let chunk = retained_chunk(parts, None, None, Some(&mut pools.chunks));
        pools.manifests.store_slice(std::iter::once(chunk))
    } else {
        Arc::from([ChunkRef::new(parts.drain(..).collect())])
    }
}
