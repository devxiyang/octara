//! Write-only mapped frame slots. The CPU command planner never reads mapped records.

#[cfg(test)]
mod tests;

use super::commands::{DrawCommand, DrawCommands, FrameCommands};
use crate::{GpuContext, VulkanError, context::Device, memory::Buffer};
use bytemuck::Pod;
use octara_render::frame::{
    abi::{ClipNode, ClipShape, CurveBand, DrawItem, FrameHeader, FrameStream, ParamRecord, QuadraticBezier, Transform2D},
    ops::{GlyphRasterJob, PassOp},
    writer::{FrameError, FrameWriter, NullFrameWriter},
};
use std::{
    cell::RefCell,
    ops::Range,
    rc::Rc,
    sync::{Arc, Weak},
};

const ACTIVE_SLOTS: usize = 2;
const MAX_BYTES_PER_SLOT: u32 = 64 * 1024 * 1024;
const START_COUNTS: [u32; FrameStream::COUNT] = [256, 128, 128, 512, 32, 64, 16, 8, 256, 128, 512];

#[derive(Clone, Default)]
pub(crate) struct MappedFramePool(Rc<RefCell<PoolState>>);

struct PoolState {
    device: Weak<Device>,
    generation: u64,
    epoch: u64,
    in_use: usize,
    next_counts: [u32; FrameStream::COUNT],
    idle: Vec<MappedStorage>,
}

impl Default for PoolState {
    fn default() -> Self {
        Self { device: Weak::new(), generation: 0, epoch: 0, in_use: 0, next_counts: START_COUNTS, idle: Vec::new() }
    }
}

impl MappedFramePool {
    pub(crate) fn writer(
        &self,
        context: &GpuContext,
        generation: u64,
        viewport_px: [f32; 2],
        scale: f32,
    ) -> Result<MappedVulkanFrameWriter, VulkanError> {
        if !context.supports_mapped_frames() {
            return Err(VulkanError::Invalid("coherently mapped Vulkan frame streams require an integrated device"));
        }
        let mut pool = self.0.borrow_mut();
        let device = Arc::downgrade(&context.device);
        if !Weak::ptr_eq(&pool.device, &device) || pool.generation != generation {
            *pool = PoolState { device, generation, epoch: pool.epoch.wrapping_add(1), ..PoolState::default() };
        }
        if pool.in_use >= ACTIVE_SLOTS {
            return Err(VulkanError::Busy);
        }
        let storage = match pool.idle.pop() {
            Some(storage) if fits(storage.counts, pool.next_counts) => storage,
            _ => MappedStorage::new(&context.device, pool.next_counts)?,
        };
        pool.in_use += 1;
        let lease = Lease { pool: self.clone(), epoch: pool.epoch, generation, storage: Some(storage) };
        Ok(MappedVulkanFrameWriter {
            lease,
            validator: NullFrameWriter::new(viewport_px, scale),
            counts: [0; FrameStream::COUNT],
            commands: CommandStorage::default(),
            overflowed: false,
        })
    }

    /// Apply a pressure event to future allocations. A leased slot retires normally.
    pub(crate) fn trim(&self) {
        let mut pool = self.0.borrow_mut();
        pool.idle.clear();
        pool.next_counts = START_COUNTS;
    }
}

struct MappedStorage {
    buffer: Buffer,
    counts: [u32; FrameStream::COUNT],
    offsets: [u32; FrameStream::COUNT],
}

impl MappedStorage {
    fn new(device: &Arc<Device>, counts: [u32; FrameStream::COUNT]) -> Result<Self, VulkanError> {
        let (offsets, bytes) = layout(counts).ok_or(VulkanError::Invalid("mapped Vulkan frame storage exceeds its slot budget"))?;
        let buffer = Buffer::mapped_frame(device, u64::from(bytes))?;
        Ok(Self { buffer, counts, offsets })
    }
}

struct Lease {
    pool: MappedFramePool,
    epoch: u64,
    generation: u64,
    storage: Option<MappedStorage>,
}

impl Lease {
    fn storage(&self) -> &MappedStorage {
        self.storage.as_ref().expect("mapped frame lease has storage")
    }

    fn storage_mut(&mut self) -> &mut MappedStorage {
        self.storage.as_mut().expect("mapped frame lease has storage")
    }

    fn request_growth(&self, required: [u32; FrameStream::COUNT]) {
        let mut pool = self.pool.0.borrow_mut();
        if pool.epoch != self.epoch {
            return;
        }
        let exact = std::array::from_fn(|index| pool.next_counts[index].max(required[index]));
        let rounded = exact.map(|count| count.checked_next_power_of_two().unwrap_or(count));
        if layout(rounded).is_some() {
            pool.next_counts = rounded;
        } else if layout(exact).is_some() {
            pool.next_counts = exact;
        } else if layout(required).is_some() {
            // A previous viewport may have grown unrelated sections. Rebalance
            // toward the actual overflowed frame rather than keeping old peaks.
            pool.next_counts = required;
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut pool = self.pool.0.borrow_mut();
        if pool.epoch != self.epoch {
            return;
        }
        pool.in_use -= 1;
        if let Some(storage) = self.storage.take().filter(|storage| storage.counts == pool.next_counts) {
            pool.idle.push(storage);
        }
    }
}

fn fits(capacity: [u32; FrameStream::COUNT], required: [u32; FrameStream::COUNT]) -> bool {
    capacity.into_iter().zip(required).all(|(capacity, required)| required <= capacity)
}

fn layout(counts: [u32; FrameStream::COUNT]) -> Option<([u32; FrameStream::COUNT], u32)> {
    let mut offsets = [0; FrameStream::COUNT];
    let mut used = 0_u32;
    for stream in FrameStream::ALL {
        let index = stream as usize;
        let offset = used.checked_next_multiple_of(16)?;
        offsets[index] = offset;
        used = offset.checked_add(counts[index].checked_mul(stream.stride())?)?;
    }
    let used = used.checked_add(size_of::<FrameHeader>() as u32)?;
    (used <= MAX_BYTES_PER_SLOT).then_some((offsets, used))
}

#[derive(Default)]
struct CommandStorage {
    transforms: Vec<Transform2D>,
    clip_nodes: Vec<ClipNode>,
    draws: Vec<DrawCommand>,
    pass_ops: Vec<PassOp>,
    raster_jobs: Vec<GlyphRasterJob>,
}

/// An exclusive typed append lease for coherent, device-local Vulkan storage.
pub struct MappedVulkanFrameWriter {
    lease: Lease,
    validator: NullFrameWriter,
    counts: [u32; FrameStream::COUNT],
    commands: CommandStorage,
    overflowed: bool,
}

/// A sealed Vulkan frame whose typed records are already in GPU-visible storage.
pub struct MappedVulkanFrame {
    lease: Lease,
    header: FrameHeader,
    commands: CommandStorage,
}

impl MappedVulkanFrame {
    /// The canonical typed stream header, independent of Vulkan's slot capacities.
    pub fn header(&self) -> &FrameHeader {
        &self.header
    }

    pub(super) fn address(&self) -> u64 {
        self.lease.storage().buffer.address
    }

    pub(crate) fn belongs_to(&self, device: &Arc<Device>, generation: Option<u64>) -> bool {
        generation.is_none_or(|generation| generation == self.lease.generation) && self.lease.storage().buffer.belongs_to(device)
    }

    pub(super) fn commands(&self) -> FrameCommands<'_> {
        FrameCommands {
            header: &self.header,
            transforms: &self.commands.transforms,
            clip_nodes: &self.commands.clip_nodes,
            draws: DrawCommands::Mapped(&self.commands.draws),
            pass_ops: &self.commands.pass_ops,
            raster_jobs: &self.commands.raster_jobs,
        }
    }
}

impl MappedVulkanFrameWriter {
    /// Seals the frame. Overflow returns the slot and increases the next lease's capacity.
    pub fn finish(mut self) -> Result<MappedVulkanFrame, FrameError> {
        let header = self.seal()?;
        Ok(MappedVulkanFrame { lease: self.lease, header, commands: self.commands })
    }

    fn write_at<T: Pod>(&mut self, stream: FrameStream, index: u32, values: &[T]) {
        debug_assert_eq!(size_of::<T>(), stream.stride() as usize);
        let slot = stream as usize;
        let end = index as usize + values.len();
        let storage = self.lease.storage_mut();
        self.overflowed |= end > storage.counts[slot] as usize;
        if !self.overflowed {
            let offset = size_of::<FrameHeader>() + storage.offsets[slot] as usize + index as usize * size_of::<T>();
            storage.buffer.write_at(offset, values);
        }
        self.counts[slot] = end as u32;
    }

    fn write_one<T: Pod>(&mut self, stream: FrameStream, index: u32, value: T) {
        self.write_at(stream, index, &[value]);
    }
}

impl FrameWriter for MappedVulkanFrameWriter {
    fn push_transform(&mut self, value: Transform2D) -> Result<u32, FrameError> {
        let index = self.validator.push_transform(value)?;
        self.write_one(FrameStream::Transform, index, value);
        if !self.overflowed {
            self.commands.transforms.push(value);
        }
        Ok(index)
    }

    fn push_clip_node(&mut self, value: ClipNode) -> Result<u32, FrameError> {
        let index = self.validator.push_clip_node(value)?;
        self.write_one(FrameStream::ClipNode, index, value);
        if !self.overflowed {
            self.commands.clip_nodes.push(value);
        }
        Ok(index)
    }

    fn push_clip_shape(&mut self, value: ClipShape) -> Result<u32, FrameError> {
        let index = self.validator.push_clip_shape(value)?;
        self.write_one(FrameStream::ClipShape, index, value);
        Ok(index)
    }

    fn push_draw(&mut self, value: DrawItem) -> Result<u32, FrameError> {
        let index = self.validator.push_draw(value)?;
        self.write_one(FrameStream::Draw, index, value);
        if !self.overflowed {
            self.commands.draws.push(value.into());
        }
        Ok(index)
    }

    fn push_param(&mut self, value: ParamRecord) -> Result<u32, FrameError> {
        let index = self.validator.push_param(value)?;
        match value {
            ParamRecord::Gradient(value) => self.write_one(FrameStream::Gradient, index, value),
            ParamRecord::GradientStop(value) => self.write_one(FrameStream::GradientStop, index, value),
            ParamRecord::Shadow(value) => self.write_one(FrameStream::Shadow, index, value),
            ParamRecord::VideoColor(value) => self.write_one(FrameStream::VideoColor, index, value),
        }
        Ok(index)
    }

    fn push_transient_curves(
        &mut self,
        curves: &[QuadraticBezier],
        bands: &[CurveBand],
        indices: &[u32],
    ) -> Result<Range<u32>, FrameError> {
        let curve_base = self.counts[FrameStream::QuadraticBezier as usize];
        let index_base = self.counts[FrameStream::CurveIndex as usize];
        let band_range = self.validator.push_transient_curves(curves, bands, indices)?;
        self.write_at(FrameStream::QuadraticBezier, curve_base, curves);
        for (index, &band) in band_range.clone().zip(bands) {
            self.write_one(FrameStream::CurveBand, index, CurveBand { first_index: index_base + band.first_index, ..band });
        }
        for (offset, &index) in indices.iter().enumerate() {
            self.write_one(FrameStream::CurveIndex, index_base + offset as u32, curve_base + index);
        }
        Ok(band_range)
    }

    fn push_pass_op(&mut self, value: PassOp) -> Result<u32, FrameError> {
        let index = self.validator.push_pass_op(value.clone())?;
        if !self.overflowed {
            self.commands.pass_ops.push(value);
        }
        Ok(index)
    }

    fn push_raster_job(&mut self, value: GlyphRasterJob) -> Result<u32, FrameError> {
        let index = self.validator.push_raster_job(value)?;
        if !self.overflowed {
            self.commands.raster_jobs.push(value);
        }
        Ok(index)
    }

    fn seal(&mut self) -> Result<FrameHeader, FrameError> {
        let header = self.validator.seal()?;
        if !fits(self.lease.storage().counts, header.counts) {
            self.lease.request_growth(header.counts);
            return Err(FrameError::SizeOverflow);
        }
        // The host retains canonical offsets. The shader header indexes the
        // pre-reserved, independently appended stream sections in this slot.
        let storage = self.lease.storage_mut();
        storage.buffer.write(&[FrameHeader { offsets: storage.offsets, ..header }]);
        Ok(header)
    }
}
