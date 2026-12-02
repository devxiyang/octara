use crate::{
    MetalError,
    residency::Residency,
    target::{self, Buffer, Device},
};
use objc2::runtime::ProtocolObject;
use objc2_metal::MTLBuffer;
use octara_render::{abi::PrefixListDesc, pages::PrefixList};
use std::ops::Range;

/// A version of the list inputs and their GPU-produced offsets. The window
/// retains a completed version while the next version is being scanned.
pub(crate) struct PrefixLists {
    pub(crate) inputs: Box<[PrefixList]>,
    pub(crate) largest_block_count: u32,
    descriptors: Buffer,
    extents: Buffer,
    offsets: Buffer,
    block_totals: Buffer,
    output_ranges: Box<[Range<usize>]>,
}

// Contents are uploaded before publication. The output is read only after
// command completion, and subsequent inputs always use a new allocation.
unsafe impl Send for PrefixLists {}
unsafe impl Sync for PrefixLists {}

impl PrefixLists {
    pub(crate) fn new(device: &Device, lists: &[PrefixList]) -> Result<Self, MetalError> {
        let dimensions = lists
            .iter()
            .map(|list| list.dimensions().ok_or("GPU list extents must be finite and nonnegative"))
            .collect::<Result<Vec<_>, _>>()?;
        let (_, largest_block_count) = dimensions.iter().copied().max_by_key(|&(_, blocks)| blocks).unwrap_or_default();
        let rows = dimensions.iter().map(|&(rows, _)| rows as usize).sum::<usize>();
        let blocks = dimensions.iter().map(|&(_, blocks)| blocks as usize).sum::<usize>();
        let descriptors = target::shared_buffer(device, lists.len() * size_of::<PrefixListDesc>())?;
        let extents = target::shared_buffer(device, rows * size_of::<f32>())?;
        let offsets = target::shared_buffer(device, (rows + lists.len()) * size_of::<f32>())?;
        let block_totals = target::gpu_buffer(device, blocks * size_of::<f32>())?;
        let mut next_extent = 0;
        let mut next_offset = 0;
        let mut next_block = 0;
        let mut ranges = Vec::with_capacity(lists.len());
        for (index, (list, (rows, blocks))) in lists.iter().zip(dimensions).enumerate() {
            let descriptor = PrefixListDesc {
                extents_ptr: element_address(&extents, next_extent),
                offsets_ptr: element_address(&offsets, next_offset),
                block_totals_ptr: element_address(&block_totals, next_block),
                row_count: rows,
                block_count: blocks,
                origin: list.origin,
                ..PrefixListDesc::default()
            };
            super::write(&descriptors, index, &[descriptor]);
            super::write(&extents, next_extent, &list.extents);
            let end = next_offset + rows as usize + 1;
            ranges.push(next_offset..end);
            next_extent += rows as usize;
            next_offset = end;
            next_block += blocks as usize;
        }
        Ok(Self { inputs: lists.into(), largest_block_count, descriptors, extents, offsets, block_totals, output_ranges: ranges.into() })
    }

    pub(crate) fn gpu_address(&self) -> u64 {
        self.descriptors.gpuAddress()
    }

    pub(crate) fn add_residency(&self, residency: &mut Residency) {
        for buffer in self.allocations() {
            residency.add(ProtocolObject::from_ref(&**buffer));
        }
    }

    pub(crate) fn remove_residency(&self, residency: &mut Residency) {
        for buffer in self.allocations() {
            residency.remove(ProtocolObject::from_ref(&**buffer));
        }
    }

    pub(crate) fn completed_offsets(&self, list: usize) -> Option<&[f32]> {
        let range = self.output_ranges.get(list)?;
        let ptr = self.offsets.contents().cast::<f32>().as_ptr();
        // WindowGpuState exposes only a completed list version and pins the
        // immutable allocation for the lifetime of the returned borrow.
        Some(unsafe { std::slice::from_raw_parts(ptr.add(range.start), range.len()) })
    }

    fn allocations(&self) -> [&Buffer; 4] {
        [&self.descriptors, &self.extents, &self.offsets, &self.block_totals]
    }
}

fn element_address(buffer: &Buffer, float_offset: usize) -> u64 {
    buffer.gpuAddress() + (float_offset * size_of::<f32>()) as u64
}
