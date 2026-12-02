//! Directly mapped Metal primitive segments.

use crate::{
    GpuContext, MetalError,
    target::{self, Buffer, Device},
};
use objc2::rc::Retained;
use objc2_metal::{MTLBuffer, MTLCommandQueue, MTLResource};
use octara_render::{
    abi::{PRIMS_PER_PAGE, PrimPageDesc},
    pages::{PageError, PageSegment, SegmentAllocator, SegmentLayout, SegmentStorage},
};
use std::{any::Any, ptr::NonNull, sync::Arc};

struct MetalPages(Retained<Device>);

// Metal devices can create resources from any thread.
unsafe impl Send for MetalPages {}
unsafe impl Sync for MetalPages {}

struct SharedPages(Buffer);

// Metal buffer ownership and mapping metadata can be shared across threads.
// The scene reader fence serializes writes to the mapped bytes with submissions.
unsafe impl Send for SharedPages {}
unsafe impl Sync for SharedPages {}

// SAFETY: The retained Shared buffer owns the stable, aligned mapping until drop.
unsafe impl SegmentStorage for SharedPages {
    fn as_ptr(&self) -> NonNull<u8> {
        self.0.contents().cast()
    }

    fn byte_len(&self) -> usize {
        self.0.length()
    }
}

impl SegmentAllocator for MetalPages {
    fn allocate(&self, layout: SegmentLayout) -> Result<Arc<dyn SegmentStorage>, PageError> {
        let buffer = target::shared_buffer(&self.0, layout.total_bytes()).map_err(|_| PageError::AllocationFailed)?;
        // SAFETY: This new Shared allocation has no readers and owns the complete segment.
        unsafe { buffer.contents().cast::<u8>().as_ptr().write_bytes(0, layout.total_bytes()) };
        Ok(Arc::new(SharedPages(buffer)))
    }
}

impl GpuContext {
    /// Allocates the scene's primitive storage directly in this device's Shared memory.
    pub fn page_allocator(&self) -> Arc<dyn SegmentAllocator> {
        Arc::new(MetalPages(self.queue().device()))
    }
}

#[derive(Clone)]
pub(crate) struct Segment {
    pub(crate) buffer: Buffer,
    storage: Arc<dyn SegmentStorage>,
    layout: SegmentLayout,
    direct: bool,
}

impl Segment {
    pub(crate) fn bind(device: &Device, source: &PageSegment) -> Result<Self, MetalError> {
        let storage = source.storage().clone();
        let layout = source.layout();
        let shared = (&*storage as &dyn Any).downcast_ref::<SharedPages>();
        let (buffer, direct) = match shared {
            Some(shared) if std::ptr::eq(&*shared.0.device(), device) => (shared.0.clone(), true),
            Some(_) => return Err("Mapped Metal pages belong to another device".into()),
            None => (target::shared_buffer(device, layout.total_bytes())?, false),
        };
        Ok(Self { buffer, storage, layout, direct })
    }

    pub(crate) fn is_direct(&self) -> bool {
        self.direct
    }

    pub(crate) fn matches(&self, source: &PageSegment) -> bool {
        Arc::ptr_eq(&self.storage, source.storage())
    }

    pub(crate) fn addresses(&self) -> (u64, u64) {
        let base = self.buffer.gpuAddress();
        (base, base + self.layout.header_bytes as u64)
    }

    pub(crate) fn copy_portable_page(&self, source: &PageSegment, desc: PrimPageDesc) {
        if self.direct {
            return;
        }
        // Portable scenes are used by external capture and semantic clients. The
        // native window's allocator supplies the same buffer that it binds above.
        let headers = desc.page_in_segment as usize * PRIMS_PER_PAGE;
        let payload = desc.payload_page_slot as usize * PRIMS_PER_PAGE;
        let count = desc.primitive_count();
        let payload_base = self.layout.header_bytes / size_of::<octara_render::abi::PrimPayload>();
        super::write(&self.buffer, headers, &source.headers()[headers..headers + count]);
        super::write(&self.buffer, payload_base + payload, &source.payloads()[payload..payload + count]);
    }
}
