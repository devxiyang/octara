//! Warm storage used to build and publish incremental paint snapshots.

use super::chunk::{ChildSpan, PaintNode};
use super::drawing::{Decoration, Drawing, Element};
use super::scene::{PaintScene, SceneChunks};
use super::tracks::Translation;
use octara_model::paint::{ChunkRef, FrameScene, Item, PaintChunk, Part, PrimitiveBucketPool, ScrollPlacementPool, SnapshotPool};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct PaintStorage {
    pub(super) chunks: SnapshotPool<PaintChunk>,
    pub(super) parts: SnapshotPool<[Part]>,
    pub(super) items: SnapshotPool<[Item]>,
    pub(super) manifests: SnapshotPool<[ChunkRef]>,
    pub(super) nodes: SnapshotPool<PaintNode>,
    pub(super) spans: SnapshotPool<ChildSpan>,
    pub(super) elements: SnapshotPool<Element>,
    pub(super) decorations: SnapshotPool<Decoration>,
    pub(super) drawings: SnapshotPool<Drawing>,
    pub(super) scenes: SnapshotPool<PaintScene>,
    pub(super) scene_chunks: SnapshotPool<SceneChunks>,
    pub(super) translations: SnapshotPool<[Translation]>,
    buckets: PrimitiveBucketPool,
    pub(super) part_scratch: Vec<Part>,
    pub(super) item_scratch: Vec<Item>,
}

/// Reusable storage for sampling immutable paint scenes on a presentation clock.
#[derive(Default)]
pub struct SampleScratch {
    pub(super) parts: Vec<Part>,
    pub(super) pools: SamplePools,
}

#[derive(Default)]
pub(super) struct SamplePools {
    pub(super) scrolls: ScrollPlacementPool,
    pub(super) scenes: SnapshotPool<FrameScene>,
    pub(super) manifests: SnapshotPool<[ChunkRef]>,
    pub(super) parts: SnapshotPool<[Part]>,
    pub(super) chunks: SnapshotPool<PaintChunk>,
    pub(super) reveals: SnapshotPool<[(octara_tree::NodeId, octara_model::motion::TextRevealSample)]>,
}

impl PaintStorage {
    pub(super) fn drawing(items: Arc<[Item]>, offset: octara_model::geometry::Vec2, storage: &mut Option<&mut Self>) -> Part {
        match storage {
            Some(storage) => storage.buckets.drawing(items, offset, 1.0, &mut storage.parts),
            None => Part::drawing(items, offset, 1.0),
        }
    }

    pub(super) fn parts<const N: usize>(parts: [Part; N], storage: &mut Option<&mut Self>) -> Arc<[Part]> {
        match storage {
            Some(storage) => storage.parts.store_slice(parts.into_iter()),
            None => Arc::from(parts),
        }
    }
}
