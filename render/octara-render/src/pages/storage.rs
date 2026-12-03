//! Tiered backing allocations and read leases for mapped GPU scene pages.

use super::PageError;
use crate::abi::{MAX_SEGMENTS, PRIMS_PER_PAGE, PrimHeader, PrimPayload};
use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::any::Any;
use std::ptr::NonNull;
use std::slice;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

/// Native alignment of both halves of a scene segment.
pub const SEGMENT_ALIGNMENT: usize = 16 * 1024;

pub(super) const fn first_page(index: usize) -> usize {
    match index {
        0 => 0,
        1 => 16,
        2 => 80,
        index => 336 + (index - 3) * 1024,
    }
}

/// Header and payload subranges in one aligned allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SegmentLayout {
    pub pages: usize,
    pub header_bytes: usize,
    pub payload_bytes: usize,
}

impl SegmentLayout {
    pub const fn for_index(index: usize) -> Option<Self> {
        if index >= MAX_SEGMENTS {
            return None;
        }
        let pages = first_page(index + 1) - first_page(index);
        Some(Self {
            pages,
            header_bytes: pages * PRIMS_PER_PAGE * size_of::<PrimHeader>(),
            payload_bytes: pages * PRIMS_PER_PAGE * size_of::<PrimPayload>(),
        })
    }

    pub const fn total_bytes(self) -> usize {
        self.header_bytes + self.payload_bytes
    }
}

/// An owned host-writable allocation, optionally visible to a native GPU.
///
/// # Safety
///
/// The pointer must remain valid, aligned to `SEGMENT_ALIGNMENT`, and readable and writable
/// for the initialized byte length for the entire lifetime of this storage. GPU access to
/// primitive bytes must be read-only and must hold a scene read lease. Implementations must
/// give each scene segment independently owned storage.
pub unsafe trait SegmentStorage: Any + Send + Sync {
    fn as_ptr(&self) -> NonNull<u8>;
    fn byte_len(&self) -> usize;
}

/// Allocates backing bytes for a window's scene on its owning thread.
pub trait SegmentAllocator: Send + Sync {
    fn allocate(&self, layout: SegmentLayout) -> Result<Arc<dyn SegmentStorage>, PageError>;
}

struct HostStorage {
    bytes: NonNull<u8>,
    layout: Layout,
}

// SAFETY: The allocation is uniquely owned. Access to its bytes is coordinated by the scene.
unsafe impl Send for HostStorage {}
// SAFETY: Read and write authority stays with the scene, including across device retirement.
unsafe impl Sync for HostStorage {}

// SAFETY: This owner keeps an initialized allocation at the required alignment until Drop.
unsafe impl SegmentStorage for HostStorage {
    fn as_ptr(&self) -> NonNull<u8> {
        self.bytes
    }

    fn byte_len(&self) -> usize {
        self.layout.size()
    }
}

impl Drop for HostStorage {
    fn drop(&mut self) {
        // SAFETY: The allocation was produced with this exact layout and is no longer borrowed.
        unsafe { dealloc(self.bytes.as_ptr(), self.layout) };
    }
}

/// The authoring backing for a contiguous range of fixed-size primitive pages.
pub struct PageSegment {
    storage: Arc<dyn SegmentStorage>,
    layout: SegmentLayout,
    allocated: usize,
}

impl PageSegment {
    pub(super) fn new(layout: SegmentLayout, allocator: Option<&dyn SegmentAllocator>) -> Result<Self, PageError> {
        let storage: Arc<dyn SegmentStorage> = if let Some(allocator) = allocator {
            allocator.allocate(layout)?
        } else {
            let allocation = Layout::from_size_align(layout.total_bytes(), SEGMENT_ALIGNMENT).map_err(|_| PageError::AllocationFailed)?;
            // SAFETY: SegmentLayout guarantees a positive bounded length at the required alignment.
            let bytes = NonNull::new(unsafe { alloc_zeroed(allocation) }).ok_or(PageError::AllocationFailed)?;
            Arc::new(HostStorage { bytes, layout: allocation })
        };
        if storage.byte_len() < layout.total_bytes() || !storage.as_ptr().as_ptr().addr().is_multiple_of(SEGMENT_ALIGNMENT) {
            return Err(PageError::AllocationFailed);
        }
        Ok(Self { storage, layout, allocated: 0 })
    }

    pub fn layout(&self) -> SegmentLayout {
        self.layout
    }

    pub fn storage(&self) -> &Arc<dyn SegmentStorage> {
        &self.storage
    }

    fn header_address(&self) -> *mut PrimHeader {
        self.storage.as_ptr().cast::<PrimHeader>().as_ptr()
    }

    fn payload_address(&self) -> *mut PrimPayload {
        // SAFETY: SegmentLayout describes the checked aligned subrange within the live allocation.
        unsafe { self.storage.as_ptr().as_ptr().add(self.layout.header_bytes).cast() }
    }

    /// The used prefix of the header block, including fence-retired slots.
    pub fn headers(&self) -> &[PrimHeader] {
        // SAFETY: Every exposed byte is initialized. GPU access to authored bytes is read-only.
        unsafe { slice::from_raw_parts(self.header_address(), self.allocated * PRIMS_PER_PAGE) }
    }

    /// The used prefix of the payload block, including fence-retired slots.
    pub fn payloads(&self) -> &[PrimPayload] {
        // SAFETY: Every exposed byte is initialized. GPU access to authored bytes is read-only.
        unsafe { slice::from_raw_parts(self.payload_address(), self.allocated * PRIMS_PER_PAGE) }
    }

    pub(super) fn write(&mut self, slot: usize, primitives: &[(PrimHeader, PrimPayload)]) {
        assert!(slot < self.layout.pages && primitives.len() <= PRIMS_PER_PAGE);
        let base = slot * PRIMS_PER_PAGE;
        for (index, &(mut header, payload)) in primitives.iter().enumerate() {
            header.payload_slot = index as u32;
            // SAFETY: The scene holds the exclusive page-write lease and each index fits the page.
            unsafe {
                self.header_address().add(base + index).write(header);
                self.payload_address().add(base + index).write(payload);
            }
        }
        self.allocated = self.allocated.max(slot + 1);
    }

    pub(super) fn patch_color(&mut self, slot: usize, lane: usize, color: u32) {
        assert!(slot < self.allocated && lane < PRIMS_PER_PAGE);
        let index = slot * PRIMS_PER_PAGE + lane;
        // SAFETY: The scene holds the exclusive lease and word four is the packed color.
        unsafe { std::ptr::addr_of_mut!((*self.payload_address().add(index)).words[4]).write(color) };
    }
}

const WRITER: usize = 1 << (usize::BITS - 1);

/// Scene access state that a backend can retain between submissions.
#[derive(Clone, Default)]
pub struct SceneReadFence(Arc<AtomicUsize>);

impl SceneReadFence {
    pub fn lease(&self) -> Option<SceneReadLease> {
        self.0
            .try_update(Ordering::AcqRel, Ordering::Acquire, |state| (state < WRITER - 1).then_some(state + 1))
            .ok()
            .map(|_| SceneReadLease(self.0.clone()))
    }

    pub(super) fn writable(&self) -> bool {
        self.0.load(Ordering::Acquire) == 0
    }

    pub(super) fn write(&self) -> Result<SceneWriteLease, PageError> {
        self.0.compare_exchange(0, WRITER, Ordering::AcqRel, Ordering::Acquire).map_err(|_| PageError::ReadersActive)?;
        Ok(SceneWriteLease(self.0.clone()))
    }
}

/// Pins immutable GPU page access until the associated submission has retired.
pub struct SceneReadLease(Arc<AtomicUsize>);

impl Drop for SceneReadLease {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

pub(super) struct SceneWriteLease(Arc<AtomicUsize>);

impl Drop for SceneWriteLease {
    fn drop(&mut self) {
        self.0.store(0, Ordering::Release);
    }
}
