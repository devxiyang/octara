//! Fixed-size primitive pages and GPU epoch retirement.

use std::collections::VecDeque;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use octara_core::model::image::ExternalTextureHandle;
use octara_core::model::paint::{FontFace, Sample};

use crate::curves::CurveBuf;

use crate::abi::{
    AnchorConstraint, ChunkBounds, CodeGridDesc, MAX_SEGMENTS, MotionTrack, PRIMS_PER_PAGE, ParagraphDesc, PrimHeader, PrimKind,
    PrimPageDesc, PrimPayload, ScrollbarDesc, SelectionRange, SpatialNode, WordSpan,
};

mod storage;

use storage::first_page;
pub use storage::{PageSegment, SEGMENT_ALIGNMENT, SceneReadFence, SceneReadLease, SegmentAllocator, SegmentLayout, SegmentStorage};

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, bytemuck::Pod, bytemuck::Zeroable)]
pub struct PageId(u32);

impl PageId {
    pub const fn index(self) -> u32 {
        self.0
    }

    const fn segment(self) -> usize {
        match self.0 as usize {
            0..16 => 0,
            16..80 => 1,
            80..336 => 2,
            page => 3 + (page - 336) / 1024,
        }
    }

    const fn slot(self) -> usize {
        self.0 as usize - first_page(self.segment())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageError {
    InvalidPrimitiveCount,
    InvalidPrimitiveKind,
    Capacity,
    AllocationFailed,
    ReadersActive,
    InactivePrimitive,
    InactivePage,
    DuplicatePage,
}

impl std::fmt::Display for PageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidPrimitiveCount => "a primitive page must contain between 1 and 64 entries",
            Self::InvalidPrimitiveKind => "a primitive kind is outside the GPU scene ABI",
            Self::Capacity => "all GPU scene segments are allocated",
            Self::AllocationFailed => "the GPU scene segment could not be allocated with the required alignment",
            Self::ReadersActive => "GPU commands are still reading the scene's authored pages",
            Self::InactivePrimitive => "the primitive slot is not active",
            Self::InactivePage => "the primitive page is not active",
            Self::DuplicatePage => "a primitive page appears more than once in painter order",
        })
    }
}

impl std::error::Error for PageError {}

/// A completion counter shared by a window and its GPU completion callbacks.
#[derive(Clone, Debug, Default)]
pub struct EpochReclaimer(Arc<AtomicU64>);

impl EpochReclaimer {
    /// Publishes the last epoch whose GPU work has retired on the window queue.
    pub fn complete(&self, epoch: u64) {
        self.0.fetch_max(epoch, Ordering::Release);
    }

    pub fn completed_epoch(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SceneTexture {
    Pixels(Sample),
    External(ExternalTextureHandle),
    /// Reusable slot for a producer whose frame handle can change every presentation.
    Stream(Option<ExternalTextureHandle>),
}

/// A shaped face instance whose outline must match the shaper's normalized coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneFontInstance {
    pub face: FontFace,
    pub coords: Vec<i16>,
    pub embolden: bool,
    pub skew: f32,
}

impl From<FontFace> for SceneFontInstance {
    fn from(face: FontFace) -> Self {
        Self { face, coords: Vec::new(), embolden: false, skew: 0.0 }
    }
}

#[derive(Default)]
struct PagePool {
    allocator: Option<Arc<dyn SegmentAllocator>>,
    segments: Vec<PageSegment>,
    free: Vec<PageId>,
    retired: VecDeque<(u64, PageId)>,
    next_index: u32,
}

impl PagePool {
    fn allocate(&mut self) -> Result<PageId, PageError> {
        if let Some(id) = self.free.pop() {
            return Ok(id);
        }
        let id = PageId(self.next_index);
        let layout = SegmentLayout::for_index(id.segment()).ok_or(PageError::Capacity)?;
        if id.segment() == self.segments.len() {
            self.segments.push(PageSegment::new(layout, self.allocator.as_deref())?);
        }
        self.next_index += 1;
        Ok(id)
    }

    fn retire(&mut self, page: PageId, epoch: u64) {
        let epoch = self.retired.back().map_or(epoch, |&(last, _)| last.max(epoch));
        self.retired.push_back((epoch, page));
    }

    fn reclaim(&mut self, completed_epoch: u64) -> usize {
        let mut count = 0;
        while let Some(&(epoch, page)) = self.retired.front() {
            if epoch > completed_epoch {
                break;
            }
            self.retired.pop_front();
            self.free.push(page);
            count += 1;
        }
        count
    }
}

/// CPU-owned sparse scene writes and painter order for a single window.
#[derive(Default)]
pub struct GpuScene {
    identity: SceneIdentity,
    read_fence: SceneReadFence,
    pool: PagePool,
    descs: Vec<PrimPageDesc>,
    page_order: Vec<PageId>,
    page_revisions: Vec<u64>,
    order_marks: Vec<u64>,
    scene_revision: u64,
    page_data_revision: u64,
    page_geometry_revision: u64,
    order_revision: u64,
    order_validation: u64,
    pub spatial_nodes: Vec<SpatialNode>,
    pub spatial_extras: Vec<crate::abi::SpatialExtra>,
    pub chunk_bounds: Vec<ChunkBounds>,
    pub tracks: Vec<MotionTrack>,
    pub anchors: Vec<AnchorConstraint>,
    pub scrollbars: Vec<ScrollbarDesc>,
    pub paragraphs: Vec<ParagraphDesc>,
    pub word_spans: Vec<WordSpan>,
    pub code_grids: Vec<CodeGridDesc>,
    pub selections: Vec<SelectionRange>,
    pub backdrop_parameters: Vec<crate::abi::BackdropParameters>,
    pub extension_parameters: Vec<[f32; 4]>,
    pub prefix_lists: Vec<PrefixList>,
    pub textures: Vec<SceneTexture>,
    pub fonts: Vec<SceneFontInstance>,
    pub curves: CurveBuf,
    pub flags: u32,
}

/// Opt-in list positioning input in logical pixels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PrefixList {
    /// Nonnegative finite row extents in list order, including any following gap.
    pub extents: Vec<f32>,
    pub origin: f32,
}

impl PrefixList {
    /// Returns the row and block counts when both inputs and their output range fit the GPU ABI.
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        let row_count = u32::try_from(self.extents.len()).ok()?;
        let size = self
            .extents
            .iter()
            .try_fold(0.0_f64, |sum, &extent| (extent.is_finite() && extent >= 0.0).then_some(sum + f64::from(extent)))?;
        let end = f64::from(self.origin) + size;
        (self.origin.is_finite() && size <= f64::from(f32::MAX) && end <= f64::from(f32::MAX))
            .then_some((row_count, row_count.div_ceil(crate::abi::PREFIX_SCAN_BLOCK_ROWS)))
    }
}

struct SceneIdentity(u64);

impl Default for SceneIdentity {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        assert_ne!(id, 0, "GPU scene identity exhausted");
        Self(id)
    }
}

impl GpuScene {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_segment_allocator(allocator: Arc<dyn SegmentAllocator>) -> Self {
        Self { pool: PagePool { allocator: Some(allocator), ..PagePool::default() }, ..Self::default() }
    }

    pub fn gpu_read_fence(&self) -> SceneReadFence {
        self.read_fence.clone()
    }

    pub fn gpu_read_lease(&self) -> Option<SceneReadLease> {
        self.read_fence.lease()
    }

    pub fn pages_writable(&self) -> bool {
        self.read_fence.writable()
    }

    /// Identifies revisions belonging to the same persistent allocation.
    pub fn id(&self) -> u64 {
        self.identity.0
    }

    pub fn page_order(&self) -> &[PageId] {
        &self.page_order
    }

    pub fn page_descs(&self) -> &[PrimPageDesc] {
        &self.descs
    }

    pub fn page_revision(&self, id: PageId) -> u64 {
        self.page_revisions.get(id.index() as usize).copied().unwrap_or(0)
    }

    /// Latest revision of any primitive page, descriptor, or painter order change.
    pub fn scene_revision(&self) -> u64 {
        self.scene_revision
    }

    pub fn order_revision(&self) -> u64 {
        self.order_revision
    }

    /// Latest change to the primitive page pool and its segment allocations.
    pub fn page_data_revision(&self) -> u64 {
        self.page_data_revision
    }

    /// Latest changed geometry, kind, or slot allocation. Color word patches leave it unchanged.
    pub fn page_geometry_revision(&self) -> u64 {
        self.page_geometry_revision
    }

    /// Publishes writes to spatial, motion, or expansion tables without dirtying primitive pages.
    pub fn mark_descriptors_changed(&mut self) {
        self.advance_revision();
    }

    /// Capacity for a staged commit, excluding slots still in use by the GPU.
    pub fn can_allocate_pages(&self, additional: usize) -> bool {
        let unused = first_page(MAX_SEGMENTS) - self.pool.next_index as usize;
        additional <= unused + self.pool.free.len()
    }

    /// Updates painter order while leaving allocations and primitive bytes in place.
    pub fn replace_page_order(&mut self, order: &[PageId]) -> Result<(), PageError> {
        if self.page_order == order {
            return Ok(());
        }
        self.order_validation = self.order_validation.checked_add(1).expect("page order validation exhausted");
        for id in order {
            let index = id.index() as usize;
            if self.descs.get(index).is_none_or(|desc| desc.primitive_count() == 0) {
                return Err(PageError::InactivePage);
            }
            if self.order_marks[index] == self.order_validation {
                return Err(PageError::DuplicatePage);
            }
            self.order_marks[index] = self.order_validation;
        }
        self.page_order.clear();
        self.page_order.extend_from_slice(order);
        self.order_revision = self.advance_revision();
        Ok(())
    }

    pub fn segment(&self, index: usize) -> Option<&PageSegment> {
        self.pool.segments.get(index)
    }

    pub fn segment_count(&self) -> usize {
        self.pool.segments.len()
    }

    pub fn retired_page_count(&self) -> usize {
        self.pool.retired.len()
    }

    pub fn alloc_page(
        &mut self,
        spatial_id: u32,
        chunk_id: u32,
        local_bounds: [f32; 4],
        primitives: &[(PrimHeader, PrimPayload)],
    ) -> Result<PageId, PageError> {
        validate(primitives)?;
        let _write = self.read_fence.write()?;
        let id = self.pool.allocate()?;
        let revision = self.advance_revision();
        self.pool.segments[id.segment()].write(id.slot(), primitives);
        let desc = PrimPageDesc {
            spatial_id,
            chunk_id,
            segment_and_count: ((id.segment() as u32) << 8) | primitives.len() as u32,
            page_in_segment: id.slot() as u32,
            payload_page_slot: id.slot() as u32,
            local_bounds,
            ..PrimPageDesc::default()
        };
        if id.0 as usize == self.descs.len() {
            self.descs.push(desc);
            self.page_revisions.push(revision);
            self.order_marks.push(0);
        } else {
            self.descs[id.0 as usize] = desc;
            self.page_revisions[id.0 as usize] = revision;
        }
        self.page_order.push(id);
        self.page_data_revision = revision;
        self.page_geometry_revision = revision;
        self.order_revision = revision;
        Ok(id)
    }

    /// Replaces an active page's contents, preserving its painter order and slot.
    /// The caller must have retired any GPU reads of the writable page backing.
    pub fn write_page(&mut self, id: PageId, local_bounds: [f32; 4], primitives: &[(PrimHeader, PrimPayload)]) -> Result<(), PageError> {
        validate(primitives)?;
        let _write = self.read_fence.write()?;
        let desc = active_desc(&mut self.descs, id)?;
        self.pool.segments[id.segment()].write(id.slot(), primitives);
        desc.local_bounds = local_bounds;
        desc.segment_and_count = (desc.segment_and_count & !0xff) | primitives.len() as u32;
        let revision = self.advance_revision();
        self.page_revisions[id.index() as usize] = revision;
        self.page_data_revision = revision;
        self.page_geometry_revision = revision;
        Ok(())
    }

    /// Changes only the packed color word of an existing rectangle.
    pub fn patch_color(&mut self, id: PageId, primitive_index: usize, color: u32) -> Result<(), PageError> {
        let _write = self.read_fence.write()?;
        let desc = active_desc(&mut self.descs, id)?;
        if primitive_index >= desc.primitive_count() {
            return Err(PageError::InactivePrimitive);
        }
        let segment = &mut self.pool.segments[id.segment()];
        let header = segment.headers()[id.slot() * PRIMS_PER_PAGE + primitive_index];
        if !matches!(header.kind(), Some(PrimKind::SolidOpaque | PrimKind::RoundedQuad)) {
            return Err(PageError::InvalidPrimitiveKind);
        }
        segment.patch_color(id.slot(), primitive_index, color);
        let revision = self.advance_revision();
        self.page_revisions[id.index() as usize] = revision;
        self.page_data_revision = revision;
        Ok(())
    }

    /// Removes a page from painter order and retires its slot after the GPU epoch.
    pub fn free_page(&mut self, id: PageId, submitted_epoch: u64) -> Result<(), PageError> {
        let desc = active_desc(&mut self.descs, id)?;
        desc.segment_and_count &= !0xff;
        self.page_order.retain(|&page| page != id);
        self.pool.retire(id, submitted_epoch);
        let revision = self.advance_revision();
        self.page_revisions[id.index() as usize] = revision;
        self.page_data_revision = revision;
        self.page_geometry_revision = revision;
        self.order_revision = revision;
        Ok(())
    }

    /// Recycles fence-retired slots. A single acquire load covers the whole batch.
    pub fn reclaim_pages(&mut self, reclaimer: &EpochReclaimer) -> usize {
        self.pool.reclaim(reclaimer.completed_epoch())
    }

    /// Releases empty trailing segment pairs once their last retirements complete.
    pub fn trim_empty_segments(&mut self) -> usize {
        let Ok(_write) = self.read_fence.write() else { return 0 };
        let mut retained = self.pool.segments.len();
        while retained > 1 {
            let start = first_page(retained - 1);
            let end = first_page(retained).min(self.descs.len());
            if self.descs[start..end].iter().any(|desc| desc.primitive_count() != 0)
                || self.pool.retired.iter().any(|&(_, page)| page.segment() == retained - 1)
            {
                break;
            }
            retained -= 1;
        }
        let released = self.pool.segments.len() - retained;
        if released != 0 {
            self.pool.segments.truncate(retained);
            let limit = first_page(retained);
            self.descs.truncate(limit);
            self.page_revisions.truncate(limit);
            self.order_marks.truncate(limit);
            self.pool.free.retain(|&page| page.segment() < retained);
            self.pool.next_index = self.pool.next_index.min(limit as u32);
            self.page_data_revision = self.advance_revision();
            self.page_geometry_revision = self.page_data_revision;
        }
        released
    }

    fn advance_revision(&mut self) -> u64 {
        self.scene_revision = self.scene_revision.checked_add(1).expect("primitive page revision exhausted");
        self.scene_revision
    }
}

fn validate(primitives: &[(PrimHeader, PrimPayload)]) -> Result<(), PageError> {
    if !(1..=PRIMS_PER_PAGE).contains(&primitives.len()) {
        return Err(PageError::InvalidPrimitiveCount);
    }
    if primitives.iter().any(|&(header, _)| header.kind().is_none()) {
        return Err(PageError::InvalidPrimitiveKind);
    }
    Ok(())
}

fn active_desc(descs: &mut [PrimPageDesc], id: PageId) -> Result<&mut PrimPageDesc, PageError> {
    descs.get_mut(id.0 as usize).filter(|desc| desc.primitive_count() != 0).ok_or(PageError::InactivePage)
}
