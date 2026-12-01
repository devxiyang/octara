//! Sparse invalidations from the compiler's dirty branch walk.

use super::{PaintCompiler, PaintNode, RetainedNode};
use octara_model::geometry::Rect;
use octara_model::paint::{ChunkId, ChunkRef, FrameChanges, Part, SnapshotPool};
use octara_tree::NodeId;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

#[derive(Default)]
pub(super) struct FrameInvalidations {
    chunks: Vec<ChunkId>,
    damage: Vec<Rect>,
    chunk_pool: SnapshotPool<[ChunkId]>,
    damage_pool: SnapshotPool<[Rect]>,
    publications: SnapshotPool<FrameChanges>,
}

impl FrameInvalidations {
    pub(super) fn clear(&mut self) {
        self.chunks.clear();
        self.damage.clear();
    }

    fn replace(&mut self, old: Option<&PaintNode>, new: Option<&PaintNode>) {
        self.note_chunks(old.and_then(PaintNode::settled), new.and_then(PaintNode::settled));
        let old = old.and_then(PaintNode::own_chunk);
        let new = new.and_then(PaintNode::own_chunk);
        if self.note_chunks(old, new) {
            for own in [old, new].into_iter().flatten() {
                if let Some(bounds) = own.bounds.filter(|bounds| !bounds.is_empty()) {
                    self.damage.push(bounds);
                }
                self.chunks.extend(own.chunk.parts.iter().filter_map(|part| match part {
                    Part::Chunk(child) => Some(child.chunk.id),
                    _ => None,
                }));
            }
        }
    }

    pub(super) fn placement(&mut self, node: Option<&RetainedNode>) {
        if let Some(chunk) = node.and_then(|node| node.scene.as_deref()).and_then(PaintNode::settled) {
            self.chunks.push(chunk.chunk.id);
        }
    }

    fn note_chunks(&mut self, old: Option<&ChunkRef>, new: Option<&ChunkRef>) -> bool {
        if old.zip(new).is_some_and(|(old, new)| Arc::ptr_eq(&old.chunk, &new.chunk)) || (old.is_none() && new.is_none()) {
            return false;
        }
        self.chunks.extend([old, new].into_iter().flatten().map(|chunk| chunk.chunk.id));
        true
    }

    pub(super) fn publish(&mut self, previous_revision: Option<u64>) -> Arc<FrameChanges> {
        static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);
        let revision = NEXT_REVISION
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |revision| revision.checked_add(1))
            .expect("paint scene revisions exhausted");
        self.chunks.sort_unstable();
        self.chunks.dedup();
        self.damage.dedup();
        self.publications.store(FrameChanges {
            revision,
            previous_revision,
            dirty_chunks: self.chunk_pool.store_slice(self.chunks.drain(..)),
            damage: self.damage_pool.store_slice(self.damage.drain(..)),
        })
    }
}

impl PaintCompiler {
    pub(super) fn set_node(&mut self, node: NodeId, next: Option<RetainedNode>) {
        let before = self.nodes.get(node).and_then(|node| node.scene.as_deref());
        let after = next.as_ref().and_then(|node| node.scene.as_deref());
        self.invalidations.replace(before, after);
        self.indexed.update(node, next.as_ref());
        if let Some(next) = next {
            self.nodes.insert(node, next);
        } else {
            self.nodes.remove(node);
        }
    }
}
