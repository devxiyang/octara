//! Combined tiered scene buffers and the dirty-page transfer storage for discrete devices.

use crate::{VulkanError, context::Device, memory::Buffer};
use ash::vk;
use bytemuck::Pod;
use octara_render::{abi::SegmentTable, pages::SegmentLayout};
use std::sync::Arc;

struct Segment {
    buffer: Buffer,
    layout: SegmentLayout,
}

struct Transfer {
    destination: vk::Buffer,
    region: vk::BufferCopy,
}

#[derive(Default)]
pub(crate) struct Segments {
    resident: Vec<Segment>,
    staging: Option<Buffer>,
    transfers: Vec<Transfer>,
    next_upload: usize,
}

impl Segments {
    pub(super) fn resize(&mut self, device: &Arc<Device>, count: usize) -> Result<SegmentTable, VulkanError> {
        while self.resident.len() < count {
            let layout = SegmentLayout::for_index(self.resident.len()).expect("scene segment index");
            let buffer = Buffer::scene_segment(device, layout.total_bytes() as u64)?;
            self.resident.push(Segment { buffer, layout });
        }
        self.resident.truncate(count);
        let mut table = SegmentTable::default();
        for (index, segment) in self.resident.iter().enumerate() {
            table.header_segments[index] = segment.buffer.address;
            table.payload_segments[index] = segment.buffer.address + segment.layout.header_bytes as u64;
        }
        Ok(table)
    }

    pub(super) fn needs_transfer(&self, index: usize) -> bool {
        !self.resident[index].buffer.is_mapped()
    }

    pub(super) fn prepare_upload(&mut self, device: &Arc<Device>, bytes: usize) -> Result<(), VulkanError> {
        self.transfers.clear();
        self.next_upload = 0;
        if bytes != 0 && self.staging.as_ref().is_none_or(|buffer| buffer.size < bytes as u64) {
            self.staging = Some(Buffer::new(device, bytes.next_power_of_two() as u64, vk::BufferUsageFlags::TRANSFER_SRC, true)?);
        }
        Ok(())
    }

    pub(super) fn write_headers<T: Pod>(&mut self, index: usize, offset: usize, values: &[T]) -> Result<(), VulkanError> {
        self.write(index, offset, values)
    }

    pub(super) fn write_payloads<T: Pod>(&mut self, index: usize, offset: usize, values: &[T]) -> Result<(), VulkanError> {
        self.write(index, self.resident[index].layout.header_bytes + offset, values)
    }

    fn write<T: Pod>(&mut self, index: usize, offset: usize, values: &[T]) -> Result<(), VulkanError> {
        if values.is_empty() {
            return Ok(());
        }
        let buffer = &mut self.resident[index].buffer;
        if buffer.is_mapped() {
            return buffer.write_segment(offset, values);
        }
        let staging = self.staging.as_mut().expect("preallocated dirty page storage");
        let size = size_of_val(values);
        staging.write_at(self.next_upload, values);
        self.transfers.push(Transfer {
            destination: buffer.raw,
            region: vk::BufferCopy::default().src_offset(self.next_upload as u64).dst_offset(offset as u64).size(size as u64),
        });
        self.next_upload += size;
        Ok(())
    }

    pub(crate) fn record(&self, raw: &ash::Device, command: vk::CommandBuffer) {
        if let Some(staging) = &self.staging {
            for transfer in &self.transfers {
                // SAFETY: Each transfer owns a live in-bounds aligned range until the frame retires.
                unsafe { raw.cmd_copy_buffer(command, staging.raw, transfer.destination, &[transfer.region]) };
            }
        }
    }

    pub(super) fn submitted(&mut self) {
        self.transfers.clear();
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.resident.iter().map(|segment| segment.buffer.size).sum::<u64>() + self.staging.as_ref().map_or(0, |buffer| buffer.size)
    }
}
