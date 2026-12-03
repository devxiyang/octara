//! Shared device-local allocations for small sampled images.

use crate::{VulkanError, context::Device};
use ash::vk;
use std::{
    ops::Range,
    sync::{Arc, Mutex},
};

const BLOCK_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct ImageHeap {
    blocks: Vec<Arc<Block>>,
}

impl ImageHeap {
    pub(crate) fn reserve(&mut self, device: &Arc<Device>, requirements: vk::MemoryRequirements) -> Result<Lease, VulkanError> {
        let memory_type = device.memory_type(requirements.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)?;
        for block in &self.blocks {
            if block.memory_type == memory_type
                && let Some(region) = block.take(requirements)
            {
                return Ok(Lease { block: block.clone(), region });
            }
        }
        let size = BLOCK_BYTES.max(requirements.size);
        let info = vk::MemoryAllocateInfo::default().allocation_size(size).memory_type_index(memory_type);
        // SAFETY: The memory type supports the image requirements.
        let memory = unsafe { device.raw.allocate_memory(&info, None) }?;
        let block = Arc::new(Block { device: device.clone(), memory, memory_type, free: Mutex::new(std::iter::once(0..size).collect()) });
        let region = block.take(requirements).expect("the first image fits its new memory block");
        self.blocks.push(block.clone());
        Ok(Lease { block, region })
    }

    pub(crate) fn trim(&mut self) {
        self.blocks.retain(|block| Arc::strong_count(block) != 1);
    }
}

struct Block {
    device: Arc<Device>,
    memory: vk::DeviceMemory,
    memory_type: u32,
    free: Mutex<Vec<Range<u64>>>,
}

impl Block {
    fn take(&self, requirements: vk::MemoryRequirements) -> Option<Range<u64>> {
        let mut free = self.free.lock().expect("image allocation block");
        let (index, allocation) = free.iter().enumerate().find_map(|(index, range)| {
            let start = range.start.div_ceil(requirements.alignment) * requirements.alignment;
            let end = start.checked_add(requirements.size)?;
            (end <= range.end).then_some((index, start..end))
        })?;
        let range = free.remove(index);
        if allocation.end < range.end {
            free.insert(index, allocation.end..range.end);
        }
        if range.start < allocation.start {
            free.insert(index, range.start..allocation.start);
        }
        Some(allocation)
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        // SAFETY: No image retains this allocation block.
        unsafe { self.device.raw.free_memory(self.memory, None) };
    }
}

/// The image's window or cache retains this range until its readers retire.
pub(crate) struct Lease {
    block: Arc<Block>,
    region: Range<u64>,
}

impl Lease {
    pub(crate) fn binding(&self) -> (vk::DeviceMemory, u64) {
        (self.block.memory, self.region.start)
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut free = self.block.free.lock().expect("image allocation block");
        let mut index = free.partition_point(|range| range.start < self.region.start);
        let mut region = self.region.clone();
        if index > 0 && free[index - 1].end == region.start {
            index -= 1;
            region.start = free.remove(index).start;
        }
        if index < free.len() && region.end == free[index].start {
            region.end = free.remove(index).end;
        }
        free.insert(index, region);
    }
}
