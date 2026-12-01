//! Immutable packed geometry in mapped Vulkan buffer pages.

use super::buffers::{self, Buffers};
use crate::{
    device::Device,
    ring::{Arena, BufferSlice, Frame},
};
use octara_render::plan::ScheduledChunk;
use std::{
    collections::HashMap,
    ops::Range,
    sync::{Arc, Weak},
};

const PAGE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub(super) struct ChunkPool {
    pages: Vec<Option<Page>>,
    resident: HashMap<usize, Resident>,
}

struct Resident {
    plan: Weak<ScheduledChunk>,
    allocation: Arc<Allocation>,
}

pub(super) struct Allocation {
    // The frame can outlive the owner of the page pool.
    _arena: Arc<Arena>,
    page: usize,
    range: Range<usize>,
    payload: [Option<BufferSlice>; 11],
}

impl Allocation {
    pub(super) fn buffers(&self, transient: Buffers) -> Buffers {
        transient.with_payload(self.payload)
    }
}

struct Page {
    arena: Arc<Arena>,
    capacity: usize,
    free: Vec<Range<usize>>,
}

impl ChunkPool {
    pub(super) fn collect(&mut self, trim: bool) {
        self.resident.retain(|_, resident| {
            let allocation = &resident.allocation;
            if resident.plan.strong_count() != 0 || Arc::strong_count(allocation) != 1 {
                return true;
            }
            self.pages[allocation.page].as_mut().expect("Vulkan chunk page").release(allocation.range.clone());
            false
        });
        if trim {
            for page in &mut self.pages {
                if page.as_ref().is_some_and(Page::unused) {
                    *page = None;
                }
            }
            while self.pages.last().is_some_and(Option::is_none) {
                self.pages.pop();
            }
        }
    }

    pub(super) fn prepare(
        &mut self,
        device: &Arc<Device>,
        frame: &mut Frame<'_>,
        chunk: &Arc<ScheduledChunk>,
    ) -> Result<(Arc<Allocation>, u64, u32), String> {
        let key = Arc::as_ptr(chunk).addr();
        if let Some(resident) = self.resident.get(&key) {
            frame.retain(resident.allocation.clone());
            return Ok((resident.allocation.clone(), 0, 0));
        }
        let payload = buffers::payload_slices(&chunk.instances, &chunk.clips);
        let alignment = buffers::alignment(device);
        let size = buffers::payload_reservation(payload, alignment);
        debug_assert!(size > 0, "only drawable Vulkan chunks are uploaded");
        let (page, range, new_page) = self.reserve(device, size)?;
        let storage = self.pages[page].as_mut().expect("reserved Vulkan chunk page");
        let mut cursor = range.start;
        let result = buffers::pack_payload(device, payload, |bytes| {
            let start = cursor;
            cursor += bytes.len().next_multiple_of(alignment);
            debug_assert!(cursor <= range.end);
            // SAFETY: This reservation is disjoint from every live and pending chunk read.
            unsafe { storage.arena.write_at(start, bytes) };
            Ok(storage.arena.slice(start, bytes.len()))
        });
        let (payload, uploaded) = match result {
            Ok(data) => data,
            Err(error) => {
                storage.release(range);
                return Err(error);
            }
        };
        let allocation = Arc::new(Allocation { _arena: storage.arena.clone(), page, range, payload });
        frame.retain(allocation.clone());
        self.resident.insert(key, Resident { plan: Arc::downgrade(chunk), allocation: allocation.clone() });
        Ok((allocation, uploaded, u32::from(new_page)))
    }

    fn reserve(&mut self, device: &Arc<Device>, bytes: usize) -> Result<(usize, Range<usize>, bool), String> {
        for (index, page) in self.pages.iter_mut().enumerate() {
            if let Some(range) = page.as_mut().and_then(|page| page.reserve(bytes)) {
                return Ok((index, range, false));
            }
        }
        let capacity = bytes.max(PAGE_BYTES).checked_next_power_of_two().ok_or("Vulkan chunk page capacity overflow")?;
        let arena = Arc::new(Arena::new(device.clone(), capacity)?);
        let mut page = Page { arena, capacity, free: std::iter::once(0..capacity).collect() };
        let range = page.reserve(bytes).expect("new Vulkan chunk page fits its allocation");
        if let Some(index) = self.pages.iter().position(Option::is_none) {
            self.pages[index] = Some(page);
            return Ok((index, range, true));
        }
        let index = self.pages.len();
        self.pages.push(Some(page));
        Ok((index, range, true))
    }
}

impl Page {
    fn unused(&self) -> bool {
        matches!(&self.free[..], [range] if range.start == 0 && range.end == self.capacity)
    }

    fn reserve(&mut self, bytes: usize) -> Option<Range<usize>> {
        let index = self.free.iter().position(|range| range.len() >= bytes)?;
        let first = self.free[index].start;
        self.free[index].start += bytes;
        if self.free[index].is_empty() {
            self.free.remove(index);
        }
        Some(first..first + bytes)
    }

    fn release(&mut self, mut range: Range<usize>) {
        let mut index = self.free.partition_point(|free| free.start < range.start);
        if index > 0 && self.free[index - 1].end == range.start {
            index -= 1;
            range.start = self.free.remove(index).start;
        }
        if index < self.free.len() && range.end == self.free[index].start {
            range.end = self.free.remove(index).end;
        }
        self.free.insert(index, range);
    }
}
