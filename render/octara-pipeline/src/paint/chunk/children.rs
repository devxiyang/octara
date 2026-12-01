//! Persistent, paint-ordered child lists and spans.

use super::*;

/// A persistent, ordered view of a node's immediate children. Absent children keep their slots.
#[derive(Clone, Debug, Default)]
pub(in crate::paint) struct ChildList {
    index: ChildIndex,
    pub(super) root: Option<Arc<ChildSpan>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::paint) struct SlotPlacement {
    spatial_id: SpatialId,
    offset: Vec2,
}

impl SlotPlacement {
    pub(in crate::paint) fn new(node: NodeId, offset: Vec2) -> Self {
        // Slot placements grow down from the high end while scroll and mixed-scope slots grow up.
        Self { spatial_id: SpatialId::Entity(node, SpatialPart::VirtualSlot), offset }
    }

    pub(super) fn apply(self, chunk: ChunkRef) -> ChunkRef {
        chunk.translated(self.spatial_id, self.offset)
    }
}

#[derive(Debug)]
pub(in crate::paint) struct ChildPaint {
    pub node: Option<Arc<PaintNode>>,
    pub placement: Option<SlotPlacement>,
}

impl ChildPaint {
    pub(super) fn emit(&self, emit: impl FnOnce(&PaintNode, &mut Vec<Part>), output: &mut Vec<Part>) {
        let Some(node) = &self.node else { return };
        if let Some(placement) = self.placement {
            let mut parts = Vec::new();
            emit(node, &mut parts);
            if !parts.is_empty() {
                output.push(Part::Chunk(placement.apply(ChunkRef::new(parts.into()))));
            }
        } else {
            emit(node, output);
        }
    }
}

#[derive(Debug)]
pub(in crate::paint) struct ChildSpan {
    len: usize,
    pub(super) content: SpanContent,
    pub(super) settled: Option<ChunkRef>,
    pub(super) coverage: Option<Rect>,
    pub(super) timing: Timing,
    pub(super) scope: SpanScope,
    pub(super) contains_native: bool,
    pub(super) has_reveals: bool,
    pub(super) has_projected_layers: bool,
}

#[derive(Debug)]
pub(super) enum SpanContent {
    Leaf(ChildPaint),
    Branch(Arc<ChildSpan>, Arc<ChildSpan>),
}

// Small sibling groups need no heap-backed slot index. Large groups address
// the child rank directly by entity slot for incremental path copies.
#[derive(Clone, Debug)]
enum ChildIndex {
    Inline(SmallVec<[(NodeId, i32); 4]>),
    Paged(Arc<EntityMap<(usize, i32)>>),
}

impl Default for ChildIndex {
    fn default() -> Self {
        Self::Inline(SmallVec::new())
    }
}

impl ChildIndex {
    fn new_paged() -> Self {
        Self::Paged(Arc::new(EntityMap::new()))
    }

    fn get(&self, node: NodeId) -> Option<(usize, i32)> {
        match self {
            Self::Inline(entries) => {
                entries.iter().enumerate().find_map(|(ordinal, &(id, z_index))| (id == node).then_some((ordinal, z_index)))
            }
            Self::Paged(entries) => entries.get(node).copied(),
        }
    }

    fn insert(&mut self, node: NodeId, value: (usize, i32)) {
        match self {
            Self::Inline(entries) => entries.push((node, value.1)),
            Self::Paged(entries) => {
                Arc::get_mut(entries).expect("unpublished child index").insert(node, value);
            }
        }
    }
}

impl ChildList {
    pub(in crate::paint) fn new(children: impl ExactSizeIterator<Item = (NodeId, i32, ChildPaint)>, rebuilt: &mut u64) -> Self {
        let len = children.len();
        if len == 0 {
            return Self::default();
        }
        let mut index = if len <= 4 { ChildIndex::Inline(SmallVec::new()) } else { ChildIndex::new_paged() };
        let mut children = children.enumerate().map(|(ordinal, (id, z_index, node))| {
            index.insert(id, (ordinal, z_index));
            node
        });
        let root = ChildSpan::build(len, &mut children, rebuilt);
        Self { index, root: Some(root) }
    }

    pub(in crate::paint) fn has_z_index(&self, node: NodeId, z_index: i32) -> bool {
        self.index.get(node).is_some_and(|(_, previous)| previous == z_index)
    }

    pub(in crate::paint) fn replace(&mut self, node: NodeId, child: ChildPaint, rebuilt: &mut u64, storage: &mut PaintStorage) {
        if let Some((index, _)) = self.index.get(node) {
            let root = self.root.as_mut().expect("indexed children");
            *root = root.replace(index, child, rebuilt, &mut Some(storage));
        }
    }
}

impl ChildSpan {
    fn build(len: usize, children: &mut impl Iterator<Item = ChildPaint>, rebuilt: &mut u64) -> Arc<Self> {
        if len == 1 {
            Self::leaf(children.next().expect("remaining child"), None, rebuilt, &mut None)
        } else {
            let left = Self::build(len / 2, children, rebuilt);
            let right = Self::build(len - len / 2, children, rebuilt);
            Self::branch(left, right, None, rebuilt, &mut None)
        }
    }

    fn leaf(child: ChildPaint, previous_slot: Option<&ChunkRef>, rebuilt: &mut u64, storage: &mut Option<&mut PaintStorage>) -> Arc<Self> {
        *rebuilt = rebuilt.saturating_add(1);
        let node = child.node.as_ref();
        let (timing, settled, coverage) = node.map_or_else(
            || (Timing::default(), None, Some(Rect::default())),
            |node| {
                let (settled, coverage) = if let Some(placement) = child.placement {
                    let settled = node.settled.as_ref().map(|chunk| {
                        if chunk.spatial_id == SpatialId::Inherited {
                            return placement.apply(chunk.clone());
                        }
                        // Keep the slot's fixed offset outside the node's sampled translation.
                        let wrapper = if let Some(previous) = previous_slot.filter(
                            |previous| matches!(previous.chunk.parts.as_ref(), [Part::Chunk(old)] if Arc::ptr_eq(&old.chunk, &chunk.chunk)),
                        ) {
                            previous.clone()
                        } else {
                            let parts = PaintStorage::parts([Part::Chunk(chunk.clone())], storage);
                            retained_chunk(parts, None, previous_slot, storage.as_deref_mut().map(|s| &mut s.chunks))
                        };
                        placement.apply(wrapper)
                    });
                    let coverage =
                        node.coverage.map(|rect| Rect::new(rect.x + placement.offset.x, rect.y + placement.offset.y, rect.w, rect.h));
                    (settled, coverage)
                } else {
                    (node.settled.clone(), node.coverage)
                };
                (node.timing, settled, coverage)
            },
        );
        let scope =
            node.map_or(SpanScope::Empty, |node| if node.resolves_scopes { SpanScope::Mixed } else { SpanScope::Shared(node.scope) });
        let contains_native = node.is_some_and(|node| node.contains_native);
        let has_reveals = node.is_some_and(|node| node.has_reveals);
        let has_projected_layers = node.is_some_and(|node| node.has_projected_layers);
        Self::store(
            storage,
            Self {
                len: 1,
                content: SpanContent::Leaf(child),
                settled,
                coverage,
                timing,
                scope,
                contains_native,
                has_reveals,
                has_projected_layers,
            },
        )
    }

    fn branch(
        left: Arc<Self>,
        right: Arc<Self>,
        previous: Option<&Self>,
        rebuilt: &mut u64,
        storage: &mut Option<&mut PaintStorage>,
    ) -> Arc<Self> {
        *rebuilt = rebuilt.saturating_add(1);
        let coverage = left.coverage.zip(right.coverage).map(|(left, right)| union(left, right));
        let settled = match (&left.settled, &right.settled) {
            (Some(left), Some(right)) => {
                let prior = previous.and_then(|span| match &span.content {
                    SpanContent::Branch(left, right) if left.settled.is_some() && right.settled.is_some() => span.settled.as_ref(),
                    _ => None,
                });
                let parts = PaintStorage::parts([Part::Chunk(left.clone()), Part::Chunk(right.clone())], storage);
                Some(retained_chunk(parts, coverage, prior, storage.as_deref_mut().map(|s| &mut s.chunks)))
            }
            (left, right) => left.as_ref().or(right.as_ref()).cloned(),
        };
        Self::store(
            storage,
            Self {
                len: left.len + right.len,
                timing: left.timing.combine(right.timing),
                coverage,
                scope: left.scope.combine(right.scope),
                contains_native: left.contains_native || right.contains_native,
                has_reveals: left.has_reveals || right.has_reveals,
                has_projected_layers: left.has_projected_layers || right.has_projected_layers,
                content: SpanContent::Branch(left, right),
                settled,
            },
        )
    }

    fn store(storage: &mut Option<&mut PaintStorage>, span: Self) -> Arc<Self> {
        match storage {
            Some(storage) => storage.spans.store(span),
            None => Arc::new(span),
        }
    }

    fn replace(self: &Arc<Self>, index: usize, child: ChildPaint, rebuilt: &mut u64, storage: &mut Option<&mut PaintStorage>) -> Arc<Self> {
        match &self.content {
            SpanContent::Leaf(previous) => {
                let same_node = previous
                    .node
                    .as_ref()
                    .zip(child.node.as_ref())
                    .map_or(previous.node.is_none() && child.node.is_none(), |(a, b)| Arc::ptr_eq(a, b));
                if same_node && previous.placement == child.placement {
                    self.clone()
                } else {
                    let previous_slot = self
                        .settled
                        .as_ref()
                        .filter(|_| previous.placement.is_some() && previous.node.as_ref().is_some_and(|node| node.translates));
                    Self::leaf(child, previous_slot, rebuilt, storage)
                }
            }
            SpanContent::Branch(left, right) if index < left.len => {
                let changed = left.replace(index, child, rebuilt, storage);
                if Arc::ptr_eq(left, &changed) { self.clone() } else { Self::branch(changed, right.clone(), Some(self), rebuilt, storage) }
            }
            SpanContent::Branch(left, right) => {
                let changed = right.replace(index - left.len, child, rebuilt, storage);
                if Arc::ptr_eq(right, &changed) { self.clone() } else { Self::branch(left.clone(), changed, Some(self), rebuilt, storage) }
            }
        }
    }

    pub(super) fn emit<const COUNT: bool>(&self, sample: &mut SceneSample<COUNT>, output: &mut Vec<Part>) {
        if COUNT {
            sample.work.spans += 1;
        }
        if !self.timing.timed_at(sample.time) {
            append_chunk(self.settled.as_ref(), output);
            return;
        }
        match &self.content {
            SpanContent::Leaf(child) => child.emit(|node, output| node.emit(sample, output), output),
            SpanContent::Branch(left, right) => {
                left.emit(sample, output);
                right.emit(sample, output);
            }
        }
    }

    pub(super) fn emit_for_exit(&self, time: f64, independent: &DirtyBitmap, output: &mut Vec<Part>) {
        match &self.content {
            SpanContent::Leaf(child) => child.emit(
                |node, output| {
                    if node.element.as_ref().is_some_and(|element| !independent.contains(&element.source)) {
                        node.emit_for_exit(time, independent, output);
                    }
                },
                output,
            ),
            SpanContent::Branch(left, right) => {
                left.emit_for_exit(time, independent, output);
                right.emit_for_exit(time, independent, output);
            }
        }
    }
}

impl ChildSpan {
    pub(super) fn collect_reveals(&self, output: &mut Vec<(NodeId, TextRevealTrack, Option<Color>)>) {
        if !self.has_reveals {
            return;
        }
        match &self.content {
            SpanContent::Leaf(child) => {
                if let Some(child) = &child.node {
                    child.collect_reveals(output);
                }
            }
            SpanContent::Branch(left, right) => {
                left.collect_reveals(output);
                right.collect_reveals(output);
            }
        }
    }

    pub(super) fn flip_clips(&self, time: f64, clips: &mut DirtyBitmap) {
        if !self.has_projected_layers {
            return;
        }
        match &self.content {
            SpanContent::Leaf(child) => {
                if let Some(node) = &child.node {
                    node.flip_clips(time, clips);
                }
            }
            SpanContent::Branch(left, right) => {
                left.flip_clips(time, clips);
                right.flip_clips(time, clips);
            }
        }
    }
}
