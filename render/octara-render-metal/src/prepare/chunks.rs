//! Persistent, immutable chunk data in CPU-mapped Metal heap pages.

use super::{DrawBuffers, slices};
use crate::{
    readers::CommandReaders,
    residency::Allocation,
    ring::{ALIGNMENT, Buffer, Writer},
    target::{Command, Device},
};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use octara_model::memory::{CacheTrim, MemoryPressure};
use octara_render::plan::ScheduledChunk;
use std::{collections::HashMap, ops::Range, sync};

const PAGE_BYTES: usize = 4 * 1024 * 1024;
const OPTIONS: MTLResourceOptions = MTLResourceOptions::StorageModeShared;
const _: () = assert!(PAGE_BYTES.is_power_of_two() && PAGE_BYTES.is_multiple_of(16 * 1024));

type Heap = Retained<ProtocolObject<dyn MTLHeap>>;

#[derive(Default)]
pub(crate) struct ChunkPool {
    pages: Vec<Option<Page>>,
    resident: HashMap<usize, Resident>,
    readers: CommandReaders,
    retired: Vec<(u64, Placement)>,
    next: u64,
    allocations_changed: bool,
}

struct Resident {
    plan: sync::Weak<ScheduledChunk>,
    placement: Placement,
    buffers: DrawBuffers,
}

struct Placement {
    page: usize,
    range: Range<usize>,
}

#[derive(Clone, Copy)]
pub(crate) struct ChunkStorage {
    pub(crate) page: usize,
    pub(crate) buffers: DrawBuffers,
}

struct Page {
    buffer: Buffer,
    heap: Option<Heap>,
    free: Vec<Range<usize>>,
}

impl ChunkPool {
    pub(crate) fn take_allocations_changed(&mut self) -> bool {
        std::mem::take(&mut self.allocations_changed)
    }

    pub(crate) fn collect(&mut self) {
        let oldest = self.readers.retire().unwrap_or(self.next);
        self.retired.retain(|(after, placement)| {
            if *after > oldest {
                return true;
            }
            self.pages[placement.page].as_mut().expect("retired Metal chunk page").release(placement.range.clone());
            false
        });
        self.resident.retain(|_, resident| {
            if resident.plan.strong_count() != 0 {
                return true;
            }
            let Placement { page, range } = &resident.placement;
            if oldest == self.next {
                self.pages[*page].as_mut().expect("resident Metal chunk page").release(range.clone());
            } else {
                // The last frame owning this plan has already recorded its read.
                // Readers that arrive after retirement cannot reference this span.
                self.retired.push((self.next, Placement { page: *page, range: range.clone() }));
            }
            false
        });
    }

    pub(crate) fn trim_memory(&mut self, trim: &mut CacheTrim<'_>) {
        if trim.pressure() != MemoryPressure::Critical {
            return;
        }
        self.collect();
        for page in &mut self.pages {
            if page.as_ref().is_some_and(Page::unused) && trim.step() {
                *page = None;
                self.allocations_changed = true;
            }
        }
        while self.pages.last().is_some_and(Option::is_none) {
            self.pages.pop();
        }
    }

    pub(crate) fn prepare(
        &mut self,
        device: &Device,
        plan: &sync::Arc<ScheduledChunk>,
    ) -> Result<(Option<ChunkStorage>, u64, u32), String> {
        // Each resident entry's weak reference keeps this address unique.
        let key = sync::Arc::as_ptr(plan).addr();
        if let Some(resident) = self.resident.get(&key) {
            return Ok((Some(ChunkStorage { page: resident.placement.page, buffers: resident.buffers }), 0, 0));
        }
        if plan.batches.is_empty() {
            return Ok((None, 0, 0));
        }
        let data = slices(&plan.instances, &plan.clips, &plan.instances.chunk_headers);
        let size = DrawBuffers::reservation(data);
        let (placement, allocations) = self.reserve(device, size)?;
        let page = placement.page;
        // Reserved ranges are disjoint from live and pending GPU reads.
        let mut writer = unsafe { Writer::new(self.buffer(page), placement.range.clone()) };
        let (buffers, bytes) = DrawBuffers::write(data, &mut writer);
        self.resident.insert(key, Resident { plan: sync::Arc::downgrade(plan), placement, buffers });
        Ok((Some(ChunkStorage { page, buffers }), bytes, allocations))
    }

    pub(crate) fn record_read(&mut self, command: &Command) {
        self.readers.retire();
        self.readers.record(self.next, command);
        self.next = self.next.checked_add(1).expect("Metal chunk reader serial exhausted");
    }

    pub(crate) fn buffer(&self, page: usize) -> &Buffer {
        &self.pages[page].as_ref().expect("resident Metal chunk page").buffer
    }

    pub(crate) fn allocations(&self) -> impl Iterator<Item = &Allocation> {
        self.pages.iter().flatten().map(|page| {
            page.heap.as_ref().map_or_else(|| ProtocolObject::from_ref(&*page.buffer), |heap| ProtocolObject::from_ref(&**heap))
        })
    }

    fn reserve(&mut self, device: &Device, size: usize) -> Result<(Placement, u32), String> {
        for (page, storage) in self.pages.iter_mut().enumerate() {
            if let Some(range) = storage.as_mut().and_then(|storage| storage.reserve(size)) {
                return Ok((Placement { page, range }, 0));
            }
        }
        let mut storage = Page::new(device, size)?;
        self.allocations_changed = true;
        let range = storage.reserve(size).expect("new Metal chunk page fits its first allocation");
        let page = if let Some(page) = self.pages.iter().position(Option::is_none) {
            self.pages[page] = Some(storage);
            page
        } else {
            let page = self.pages.len();
            self.pages.push(Some(storage));
            page
        };
        Ok((Placement { page, range }, 1))
    }
}

impl Page {
    fn unused(&self) -> bool {
        matches!(self.free.as_slice(), [range] if range.start == ALIGNMENT && range.end == self.buffer.length())
    }

    fn new(device: &Device, needed: usize) -> Result<Self, String> {
        let capacity = needed
            .checked_add(ALIGNMENT)
            .map(|size| size.max(PAGE_BYTES))
            .and_then(usize::checked_next_power_of_two)
            .ok_or("Metal chunk page capacity overflow")?;
        #[cfg(not(target_abi = "sim"))]
        let (heap, buffer) = {
            let descriptor = MTLHeapDescriptor::new();
            descriptor.setResourceOptions(OPTIONS);
            descriptor.setSize(device.heapBufferSizeAndAlignWithLength_options(capacity, OPTIONS).size);
            let heap = device.newHeapWithDescriptor(&descriptor);
            let buffer = heap.as_ref().and_then(|heap| heap.newBufferWithLength_options(capacity, OPTIONS));
            (heap, buffer)
        };
        // MTLSimDevice only accepts private heaps. Keep the same CPU-mapped page allocator.
        #[cfg(target_abi = "sim")]
        let (heap, buffer) = (None, device.newBufferWithLength_options(capacity, OPTIONS));
        let buffer = buffer.ok_or_else(|| format!("Could not allocate Octara's {capacity}-byte Metal chunk page"))?;
        // Every unused shader binding can point to this initialized sentinel.
        unsafe { buffer.contents().cast::<u8>().as_ptr().write_bytes(0, ALIGNMENT) };
        let free = std::iter::once(ALIGNMENT..capacity).collect();
        Ok(Self { buffer, heap, free })
    }

    fn reserve(&mut self, size: usize) -> Option<Range<usize>> {
        let slot = self.free.iter().position(|range| range.len() >= size)?;
        let first = self.free[slot].start;
        self.free[slot].start += size;
        if self.free[slot].is_empty() {
            self.free.remove(slot);
        }
        Some(first..first + size)
    }

    fn release(&mut self, mut range: Range<usize>) {
        let mut slot = self.free.partition_point(|other| other.start < range.start);
        if slot > 0 && self.free[slot - 1].end == range.start {
            slot -= 1;
            range.start = self.free.remove(slot).start;
        }
        if slot < self.free.len() && range.end == self.free[slot].start {
            range.end = self.free.remove(slot).end;
        }
        self.free.insert(slot, range);
    }
}
