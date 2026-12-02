//! Fixed-size primitive pages and GPU epoch retirement.

use std::collections::VecDeque;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use octara_model::image::ExternalTextureHandle;
use octara_model::paint::{FontFace, Sample};

use crate::curves::CurveBuf;

use crate::abi::{
    AnchorConstraint, ChunkBounds, CodeGridDesc, MAX_SEGMENTS, MotionTrack, PAGES_PER_SEGMENT, PRIMS_PER_PAGE, ParagraphDesc, PrimHeader,
    PrimPageDesc, PrimPayload, SEGMENT_BYTES, ScrollbarDesc, SelectionRange, SpatialNode, WordSpan,
};

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, bytemuck::Pod, bytemuck::Zeroable)]
pub struct PageId(u32);

impl PageId {
    pub const fn index(self) -> u32 {
        self.0
    }

    const fn segment(self) -> usize {
        self.0 as usize / PAGES_PER_SEGMENT
    }

    const fn slot(self) -> usize {
        self.0 as usize % PAGES_PER_SEGMENT
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageError {
    InvalidPrimitiveCount,
    InvalidPrimitiveKind,
    Capacity,
    InactivePage,
}

impl std::fmt::Display for PageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidPrimitiveCount => "a primitive page must contain between 1 and 64 entries",
            Self::InvalidPrimitiveKind => "a primitive kind is outside the GPU scene ABI",
            Self::Capacity => "all GPU scene segments are allocated",
            Self::InactivePage => "the primitive page is not active",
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
}

/// Independently allocated 4 MiB header and payload blocks.
/// The paired payload block determines the number of addressable slots.
pub struct PageSegment {
    headers: Box<[PrimHeader]>,
    payloads: Box<[PrimPayload]>,
    allocated: usize,
}

impl PageSegment {
    fn new() -> Self {
        Self {
            headers: vec![PrimHeader::default(); SEGMENT_BYTES / size_of::<PrimHeader>()].into_boxed_slice(),
            payloads: vec![PrimPayload::default(); SEGMENT_BYTES / size_of::<PrimPayload>()].into_boxed_slice(),
            allocated: 0,
        }
    }

    /// The used prefix of the header block, including retained retired slots.
    pub fn headers(&self) -> &[PrimHeader] {
        &self.headers[..self.allocated * PRIMS_PER_PAGE]
    }

    /// The used prefix of the payload block, including retained retired slots.
    pub fn payloads(&self) -> &[PrimPayload] {
        &self.payloads[..self.allocated * PRIMS_PER_PAGE]
    }

    fn write(&mut self, slot: usize, primitives: &[(PrimHeader, PrimPayload)]) {
        self.allocated = self.allocated.max(slot + 1);
        let base = slot * PRIMS_PER_PAGE;
        for (index, &(mut header, payload)) in primitives.iter().enumerate() {
            header.payload_slot = index as u32;
            self.headers[base + index] = header;
            self.payloads[base + index] = payload;
        }
    }
}

#[derive(Default)]
struct PagePool {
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
        if id.segment() >= MAX_SEGMENTS {
            return Err(PageError::Capacity);
        }
        if id.segment() == self.segments.len() {
            self.segments.push(PageSegment::new());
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
    pool: PagePool,
    descs: Vec<PrimPageDesc>,
    page_order: Vec<PageId>,
    pub spatial_nodes: Vec<SpatialNode>,
    pub chunk_bounds: Vec<ChunkBounds>,
    pub tracks: Vec<MotionTrack>,
    pub anchors: Vec<AnchorConstraint>,
    pub scrollbars: Vec<ScrollbarDesc>,
    pub paragraphs: Vec<ParagraphDesc>,
    pub word_spans: Vec<WordSpan>,
    pub code_grids: Vec<CodeGridDesc>,
    pub selections: Vec<SelectionRange>,
    pub textures: Vec<SceneTexture>,
    pub fonts: Vec<FontFace>,
    pub curves: CurveBuf,
    pub flags: u32,
}

impl GpuScene {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn page_order(&self) -> &[PageId] {
        &self.page_order
    }

    pub fn page_descs(&self) -> &[PrimPageDesc] {
        &self.descs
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
        let id = self.pool.allocate()?;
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
        } else {
            self.descs[id.0 as usize] = desc;
        }
        self.page_order.push(id);
        Ok(id)
    }

    /// Replaces an active page's contents, preserving its painter order and slot.
    /// The caller must have retired any GPU reads of the writable page backing.
    pub fn write_page(&mut self, id: PageId, local_bounds: [f32; 4], primitives: &[(PrimHeader, PrimPayload)]) -> Result<(), PageError> {
        validate(primitives)?;
        let desc = active_desc(&mut self.descs, id)?;
        self.pool.segments[id.segment()].write(id.slot(), primitives);
        desc.local_bounds = local_bounds;
        desc.segment_and_count = (desc.segment_and_count & !0xff) | primitives.len() as u32;
        Ok(())
    }

    /// Removes a page from painter order and retires its slot after the GPU epoch.
    pub fn free_page(&mut self, id: PageId, submitted_epoch: u64) -> Result<(), PageError> {
        let desc = active_desc(&mut self.descs, id)?;
        desc.segment_and_count &= !0xff;
        self.page_order.retain(|&page| page != id);
        self.pool.retire(id, submitted_epoch);
        Ok(())
    }

    /// Recycles fence-retired slots. A single acquire load covers the whole batch.
    pub fn reclaim_pages(&mut self, reclaimer: &EpochReclaimer) -> usize {
        self.pool.reclaim(reclaimer.completed_epoch())
    }

    /// Releases empty trailing segment pairs once their last retirements complete.
    pub fn trim_empty_segments(&mut self) -> usize {
        let mut retained = self.pool.segments.len();
        while retained > 1 {
            let start = (retained - 1) * PAGES_PER_SEGMENT;
            let end = (retained * PAGES_PER_SEGMENT).min(self.descs.len());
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
            let limit = retained * PAGES_PER_SEGMENT;
            self.descs.truncate(limit);
            self.pool.free.retain(|&page| page.segment() < retained);
            self.pool.next_index = self.pool.next_index.min(limit as u32);
        }
        released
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
