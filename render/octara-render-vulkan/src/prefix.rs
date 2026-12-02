use crate::{VulkanError, context::Device, memory::Buffer};
use ash::vk;
use octara_render::{abi::PrefixListDesc, pages::PrefixList};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct PrefixState {
    current: Option<Lists>,
    previous: Option<Lists>,
}

struct Lists {
    source: Vec<PrefixList>,
    entries: Vec<List>,
    table: Buffer,
    largest: u32,
    epoch: Option<u64>,
}

struct List {
    _extents: Buffer,
    offsets: Buffer,
    _blocks: Buffer,
    count: usize,
}

impl PrefixState {
    fn new_lists(device: &Arc<Device>, source: &[PrefixList]) -> Result<Lists, VulkanError> {
        let limit = device.limits.max_compute_work_group_count;
        if source.len() > limit[1] as usize {
            return Err(VulkanError::Invalid("the number of list scans exceeds the Vulkan dispatch limit"));
        }
        let mut entries = Vec::with_capacity(source.len());
        let mut descriptors = Vec::with_capacity(source.len());
        let mut largest = 0;
        for list in source {
            let count = list.extents.len();
            let (row_count, block_count) = list.dimensions().ok_or(VulkanError::Invalid("invalid row lengths in a Vulkan prefix list"))?;
            if block_count > limit[0] {
                return Err(VulkanError::Invalid("the list rows exceed the Vulkan dispatch limit"));
            }
            largest = largest.max(block_count);
            let usage = vk::BufferUsageFlags::STORAGE_BUFFER;
            let mut extents = Buffer::new(device, (count * size_of::<f32>()) as u64, usage, true)?;
            let offsets = Buffer::new(device, ((count + 1) * size_of::<f32>()) as u64, usage, true)?;
            let blocks = Buffer::new(device, u64::from(block_count) * size_of::<f32>() as u64, usage, false)?;
            extents.write(&list.extents);
            descriptors.push(PrefixListDesc {
                extents_ptr: extents.address,
                offsets_ptr: offsets.address,
                block_totals_ptr: blocks.address,
                row_count,
                block_count,
                origin: list.origin,
                ..Default::default()
            });
            entries.push(List { _extents: extents, offsets, _blocks: blocks, count });
        }
        let mut table = Buffer::new(device, size_of_val(descriptors.as_slice()) as u64, vk::BufferUsageFlags::STORAGE_BUFFER, true)?;
        table.write(&descriptors);
        let source = source.iter().map(|list| PrefixList { extents: list.extents.clone(), origin: list.origin }).collect();
        Ok(Lists { source, entries, table, largest, epoch: None })
    }

    pub(crate) fn update(&mut self, device: &Arc<Device>, lists: &[PrefixList]) -> Result<(u64, u32), VulkanError> {
        if lists.is_empty() && self.current.is_none() {
            return Ok((0, 0));
        }
        let same = self.current.as_ref().is_some_and(|loaded| {
            loaded.source.len() == lists.len()
                && loaded.source.iter().zip(lists).all(|(a, b)| a.origin == b.origin && a.extents == b.extents)
        });
        if !same {
            let next = Self::new_lists(device, lists)?;
            let prior = self.current.replace(next);
            if prior.as_ref().is_some_and(|prior| prior.epoch.is_some()) {
                self.previous = prior;
            }
        }
        let state = self.current.as_ref().expect("installed Vulkan prefix lists");
        Ok((state.table.address, state.entries.len() as u32))
    }

    pub(crate) fn pending(&self) -> Option<u32> {
        self.current.as_ref().filter(|lists| lists.epoch.is_none() && !lists.entries.is_empty()).map(|lists| lists.largest)
    }

    pub(crate) fn submitted(&mut self, epoch: u64) {
        if let Some(lists) = &mut self.current
            && lists.epoch.is_none()
        {
            lists.epoch = Some(epoch);
        }
    }

    pub(crate) fn read(&self, index: usize, completed: u64) -> Option<&[f32]> {
        let lists = self.current.as_ref().filter(|lists| lists.epoch.is_some_and(|epoch| epoch <= completed)).or(self.previous.as_ref())?;
        let entry = lists.entries.get(index)?;
        // SAFETY: The caller supplies the completed timeline, and these outputs are written once per generation.
        Some(unsafe { entry.offsets.read(entry.count + 1) })
    }
}
