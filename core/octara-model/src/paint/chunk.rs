use super::SnapshotPool;
use super::{Item, PrimitiveBucketPool, PrimitiveBuckets};
use crate::geometry::{Rect, Vec2};
use crate::identity::NodeId;
use std::any::Any;
use std::num::NonZeroU64;
use std::sync::{Arc, Weak};

/// A step of a frame.
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    /// A drawing's hot primitive columns with painter-order run boundaries.
    Primitives { offset: Vec2, fade: f32, buckets: PrimitiveBuckets },
    /// A control for clips, layers, transitions, custom paint, or native content.
    Control { offset: Vec2, fade: f32, control: PaintControl },
    /// A shared span of drawing steps in the same coordinate space.
    Group(Arc<[Part]>),
    /// A shared span whose drawing is conservatively contained in `bounds`.
    CulledGroup { bounds: Rect, parts: Arc<[Part]> },
    /// A shared drawing chunk at its placement in the parent coordinate space.
    Chunk(ChunkRef),
}

/// A painter-order operation that changes state or imports external content.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintControl(Item);

impl PaintControl {
    pub fn item(&self) -> &Item {
        &self.0
    }
}

impl Part {
    /// Classifies one authored operation into its retained representation.
    pub fn item(item: Item) -> Self {
        Self::placed_item(item, Vec2::default(), 1.0)
    }

    /// Classifies a drawing while preserving its painter order and shared placement.
    pub fn drawing(items: Arc<[Item]>, offset: Vec2, fade: f32) -> Self {
        PrimitiveBucketPool::default().drawing(items, offset, fade, &mut SnapshotPool::default())
    }

    #[doc(hidden)]
    pub fn placed_item(item: Item, offset: Vec2, fade: f32) -> Self {
        if PrimitiveBuckets::is_primitive(&item) {
            Self::Primitives { offset, fade, buckets: PrimitiveBuckets::inline(item) }
        } else {
            Self::Control { offset, fade, control: PaintControl(item) }
        }
    }
}

/// The process-unique identity of a retained paint allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChunkId(NonZeroU64);

const _: () = assert!(size_of::<Option<ChunkId>>() == 8);

impl ChunkId {
    /// Allocates an identity distinct from all earlier chunks.
    pub fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id =
            NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |next| next.checked_add(1)).expect("paint chunk identities exhausted");
        Self(NonZeroU64::new(id).expect("paint chunk identities start at one"))
    }
}

impl Default for ChunkId {
    fn default() -> Self {
        Self::new()
    }
}

/// Immutable drawing operations shared by successive submissions.
#[derive(Clone, Debug)]
pub struct PaintChunk {
    pub id: ChunkId,
    pub content_rev: u64,
    pub feature_mask: u32,
    pub parts: Arc<[Part]>,
}

impl PaintChunk {
    #[doc(hidden)]
    pub fn from_parts(id: ChunkId, content_rev: u64, parts: Arc<[Part]>) -> Self {
        Self { id, content_rev, feature_mask: Self::features(&parts), parts }
    }

    pub const HAS_LAYER: u32 = 1;
    pub const HAS_3D: u32 = 1 << 1;
    pub const HAS_EXTERNAL: u32 = 1 << 2;
    pub const HAS_AUTHOR_PAINT: u32 = 1 << 3;
    pub const HAS_NATIVE_CUT: u32 = 1 << 4;
    pub const HAS_GLYPHS: u32 = 1 << 5;
    pub const HAS_BACKDROP: u32 = 1 << 6;
    pub const HAS_SHADER_CLOCK: u32 = 1 << 7;
    pub const HAS_TRANSITION: u32 = 1 << 8;
    pub const HAS_PATHS: u32 = 1 << 9;

    fn features(parts: &[Part]) -> u32 {
        let item = |item: &Item| match item {
            Item::PushLayer { .. } => Self::HAS_LAYER,
            Item::PushTransform { .. } => Self::HAS_LAYER | Self::HAS_3D,
            Item::ExternalTexture(_) => Self::HAS_EXTERNAL,
            Item::Custom(paint) => {
                use crate::custom::{BackdropEffect, ShaderMaterial};
                let backdrop = paint.program.downcast_ref::<BackdropEffect>();
                let uses_time = match backdrop {
                    Some(BackdropEffect::Shader(shader)) => shader.uses_time(),
                    _ => paint.program.downcast_ref::<ShaderMaterial>().is_some_and(|material| material.uses_time()),
                };
                Self::HAS_AUTHOR_PAINT
                    | if backdrop.is_some() { Self::HAS_BACKDROP } else { 0 }
                    | if uses_time { Self::HAS_SHADER_CLOCK } else { 0 }
            }
            Item::PushTransition(_) | Item::SkipTransition { .. } => Self::HAS_AUTHOR_PAINT | Self::HAS_TRANSITION,
            Item::Native { cut: true, .. } => Self::HAS_NATIVE_CUT,
            _ => 0,
        };
        parts.iter().fold(0, |mask, part| {
            mask | match part {
                Part::Control { control, .. } => item(control.item()),
                Part::Primitives { buckets, .. } => {
                    (u32::from(buckets.has_glyphs()) * Self::HAS_GLYPHS) | (u32::from(buckets.has_paths()) * Self::HAS_PATHS)
                }
                Part::Chunk(reference) => reference.chunk.feature_mask,
                Part::Group(parts) | Part::CulledGroup { parts, .. } => Self::features(parts),
            }
        })
    }
}

impl PartialEq for PaintChunk {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.parts, &other.parts) || self.parts == other.parts
    }
}

/// A translation key within one frame scene.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SpatialId {
    /// Inherit the enclosing translation, or use the window at the root.
    #[default]
    Inherited,
    /// A translation at a fixed column of a generational entity slot.
    Entity(NodeId, SpatialPart),
    /// A frame-local translation for a split paint run.
    Run(u32),
}

const _: () = assert!(size_of::<SpatialId>() == 8 && align_of::<SpatialId>() == 4);

impl From<u32> for SpatialId {
    fn from(run: u32) -> Self {
        if run == 0 { Self::Inherited } else { Self::Run(run) }
    }
}

/// Translation columns addressed by an entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SpatialPart {
    Content,
    VerticalScrollbar,
    HorizontalScrollbar,
    Text,
    VirtualSlot,
}

/// One occurrence of a chunk in painting order. Position and clipping can
/// change without replacing its drawing operations.
#[derive(Clone, Debug, PartialEq)]
pub struct ChunkRef {
    pub chunk: Arc<PaintChunk>,
    pub bounds: Option<Rect>,
    pub spatial_id: SpatialId,
    pub offset: Vec2,
    pub tracking: Option<NodeId>,
    pub scrollbar_origin: Option<Vec2>,
    pub placements: Option<ScrollPlacements>,
}

impl ChunkRef {
    pub fn new(parts: Arc<[Part]>) -> Self {
        Self::retained(ChunkId::new(), 0, parts)
    }

    pub fn retained(id: ChunkId, content_rev: u64, parts: Arc<[Part]>) -> Self {
        Self::from_chunk(Arc::new(PaintChunk::from_parts(id, content_rev, parts)))
    }

    #[doc(hidden)]
    pub fn from_chunk(chunk: Arc<PaintChunk>) -> Self {
        Self {
            chunk,
            bounds: None,
            spatial_id: SpatialId::Inherited,
            offset: Vec2::default(),
            tracking: None,
            scrollbar_origin: None,
            placements: None,
        }
    }

    pub fn bounded(mut self, bounds: Rect) -> Self {
        self.bounds = Some(bounds);
        self
    }

    pub fn translated(mut self, spatial_id: impl Into<SpatialId>, offset: Vec2) -> Self {
        self.spatial_id = spatial_id.into();
        self.offset = offset;
        self
    }

    pub fn attached(mut self, spatial_id: impl Into<SpatialId>, tracking: NodeId) -> Self {
        self.spatial_id = spatial_id.into();
        self.tracking = Some(tracking);
        self
    }

    pub fn with_scrollbars(mut self, origin: Vec2) -> Self {
        self.scrollbar_origin = Some(origin);
        self
    }

    pub fn with_placements(mut self, scrolls: ScrollPlacements) -> Self {
        self.placements = Some(scrolls);
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScrollPlacement {
    pub offset: Vec2,
    pub scrollbars: [Option<ScrollbarPlacement>; 2],
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScrollbarPlacement {
    pub offset: Vec2,
    pub parts: Arc<[Part]>,
}

/// An immutable, shared snapshot of the scroll placements in one frame.
///
/// Copy-on-write radix branches keep updates independent of the number of children and scrollports.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScrollPlacements(Option<Arc<ScrollEntry>>);

#[derive(Clone, Debug, PartialEq)]
enum ScrollEntry {
    Offset(NodeId, ScrollPlacement),
    Branch([Option<Arc<Self>>; 16]),
}

/// Storage for new scroll snapshots along the changed radix paths.
#[derive(Default)]
#[doc(hidden)]
pub struct ScrollPlacementPool(SnapshotPool<ScrollEntry>);

impl ScrollPlacements {
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    /// The scrollport's stable entity slot.
    pub fn spatial_id(source: NodeId) -> SpatialId {
        if source.is_synthetic() {
            return SpatialId::Inherited;
        }
        SpatialId::Entity(source, SpatialPart::Content)
    }

    pub fn scrollbar_spatial_id(source: NodeId, index: usize) -> SpatialId {
        let part = [SpatialPart::VerticalScrollbar, SpatialPart::HorizontalScrollbar][index];
        SpatialId::Entity(source, part)
    }

    pub fn text_spatial_id(source: NodeId) -> SpatialId {
        SpatialId::Entity(source, SpatialPart::Text)
    }

    pub fn same_snapshot(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }

    /// Observes the placement generation without retaining its drawings.
    pub fn downgrade(&self) -> Option<Weak<dyn Any + Send + Sync>> {
        self.0.as_ref().map(|entry| Arc::downgrade(entry) as Weak<dyn Any + Send + Sync>)
    }

    pub fn get(&self, source: NodeId) -> Option<&ScrollPlacement> {
        let key = source.index();
        let mut slot = self.0.as_deref();
        let mut shift = 0;
        while let Some(entry) = slot {
            match entry {
                ScrollEntry::Offset(id, placement) => return (*id == source).then_some(placement),
                ScrollEntry::Branch(branch) => {
                    slot = branch[((key >> shift) & 15) as usize].as_deref();
                    shift += 4;
                }
            }
        }
        None
    }

    pub fn set(&mut self, source: NodeId, placement: Option<ScrollPlacement>) {
        self.update(source, placement, None);
    }

    #[doc(hidden)]
    pub fn set_recycled(&mut self, source: NodeId, placement: Option<ScrollPlacement>, pool: &mut ScrollPlacementPool) {
        self.update(source, placement, Some(pool));
    }

    fn update(&mut self, source: NodeId, placement: Option<ScrollPlacement>, mut pool: Option<&mut ScrollPlacementPool>) {
        if self.get(source) == placement.as_ref() {
            return;
        }
        let key = source.index();
        self.0 = ScrollEntry::changed(self.0.as_ref(), source, key, 0, placement, &mut pool);
    }
}

impl ScrollEntry {
    fn store(self, pool: &mut Option<&mut ScrollPlacementPool>) -> Arc<Self> {
        match pool {
            Some(pool) => pool.0.store(self),
            None => Arc::new(self),
        }
    }

    fn changed(
        entry: Option<&Arc<Self>>,
        source: NodeId,
        key: u32,
        shift: u32,
        placement: Option<ScrollPlacement>,
        pool: &mut Option<&mut ScrollPlacementPool>,
    ) -> Option<Arc<Self>> {
        let mut branch = match entry.map(Arc::as_ref) {
            None => return placement.map(|placement| Self::Offset(source, placement).store(pool)),
            Some(Self::Offset(id, _)) if id.index() == key => {
                return placement.map(|placement| Self::Offset(source, placement).store(pool));
            }
            Some(Self::Offset(id, _)) => {
                let mut branch = std::array::from_fn(|_| None);
                branch[((id.index() >> shift) & 15) as usize] = entry.cloned();
                branch
            }
            Some(Self::Branch(branch)) => branch.clone(),
        };
        let leaf = &mut branch[((key >> shift) & 15) as usize];
        *leaf = Self::changed(leaf.as_ref(), source, key, shift + 4, placement, pool);
        let mut retained = branch.iter().flatten();
        match (retained.next(), retained.next()) {
            (None, _) => None,
            (Some(leaf), None) if matches!(**leaf, Self::Offset(..)) => Some(leaf.clone()),
            _ => Some(Self::Branch(branch).store(pool)),
        }
    }
}
