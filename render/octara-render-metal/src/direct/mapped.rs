//! Typed write-combined frame storage leased from a two-slot Apple UMA pool.

use super::{FrameData, Streams, frame_data::MappedMetadata};
use crate::{
    GpuContext, MetalError,
    residency::Residency,
    target::{Buffer, Device},
};
use bytemuck::{Pod, cast_slice};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use octara_render::frame::{
    ClipNode, ClipShape, CurveBand, DrawItem, FrameError, FrameHeader, FrameStream, FrameWriter, GlyphRasterJob, NullFrameWriter,
    ParamRecord, PassOp, QuadraticBezier, Transform2D,
};
use std::{
    cell::RefCell,
    ops::Range,
    ptr::{self, NonNull},
    rc::Rc,
};

const CAPACITIES: [usize; FrameStream::COUNT] = [128, 64, 64, 256, 8, 16, 8, 1, 64, 64, 128];
const MAX_SLOT_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct MappedPool(Rc<RefCell<PoolState>>);

struct PoolState {
    device: Retained<Device>,
    queue_id: usize,
    generation: u64,
    slots: [Option<Box<MappedSlot>>; 2],
    lent: [bool; 2],
    high_water: [usize; FrameStream::COUNT],
    pressure: bool,
    epoch: u64,
}

impl MappedPool {
    pub(crate) fn new(context: &GpuContext, generation: u64) -> Self {
        Self(Rc::new(RefCell::new(PoolState {
            device: context.owned_device(),
            queue_id: context.submit_queue_id(),
            generation,
            slots: [None, None],
            lent: [false, false],
            high_water: initial_bytes(),
            pressure: false,
            epoch: 0,
        })))
    }

    pub(crate) fn matches(&self, context: &GpuContext, generation: u64) -> bool {
        let state = self.0.borrow();
        state.queue_id == context.submit_queue_id() && state.generation == generation
    }

    pub(crate) fn owns(&self, frame: &MappedMetalFrame) -> bool {
        Rc::ptr_eq(&self.0, &frame.lease.pool.0)
    }

    pub(crate) fn set_pressure(&self, pressure: bool) {
        let mut state = self.0.borrow_mut();
        if pressure && !state.pressure {
            state.epoch = state.epoch.wrapping_add(1);
            state.high_water = initial_bytes();
            state.slots = [None, None];
        }
        state.pressure = pressure;
    }

    pub(crate) fn available(&self) -> bool {
        self.0.borrow().lent.contains(&false)
    }

    pub(crate) fn begin(&self, viewport_px: [f32; 2], scale: f32) -> Result<MappedMetalFrameWriter, MetalError> {
        let lease = {
            let mut state = self.0.borrow_mut();
            let index = state.lent.iter().position(|&lent| !lent).ok_or("both Metal mapped frame slots are in use")?;
            if let Err(error) = check_sizes(&state.high_water) {
                state.high_water = initial_bytes();
                return Err(error);
            }
            let mut slot = match state.slots[index].take() {
                Some(slot) => slot,
                None => Box::new(MappedSlot::new(&state.device, state.high_water)?),
            };
            slot.grow(&state.device, state.high_water)?;
            state.lent[index] = true;
            Lease { index, epoch: state.epoch, pool: self.clone(), slot: Some(slot), required: [0; FrameStream::COUNT] }
        };
        // A lease exclusively owns these allocations until sealing moves it into a frame.
        let destinations = lease.slot().buffers.each_ref().map(|buffer| buffer.contents().cast::<u8>());
        let lengths = lease.slot().buffers.each_ref().map(|buffer| buffer.length());
        Ok(MappedMetalFrameWriter { lease, state: NullFrameWriter::new(viewport_px, scale), destinations, lengths, overflow: false })
    }
}

fn initial_bytes() -> [usize; FrameStream::COUNT] {
    FrameStream::ALL.map(|stream| (CAPACITIES[stream as usize] * stream.stride() as usize).max(16))
}

struct MappedSlot {
    buffers: [Buffer; FrameStream::COUNT],
    residency: Residency,
    metadata: MappedMetadata,
}

impl MappedSlot {
    fn new(device: &Device, sizes: [usize; FrameStream::COUNT]) -> Result<Self, MetalError> {
        check_sizes(&sizes)?;
        let mut buffers = Vec::with_capacity(FrameStream::COUNT);
        let mut residency = Residency::new(device, "Octara write-combined frame slot")?;
        for size in sizes {
            let buffer = allocate(device, size)?;
            residency.add(ProtocolObject::from_ref(&*buffer));
            buffers.push(buffer);
        }
        residency.commit();
        let buffers = buffers.try_into().map_err(|_| MetalError::from("the Metal mapped stream table has the wrong length"))?;
        Ok(Self { buffers, residency, metadata: MappedMetadata::default() })
    }

    fn grow(&mut self, device: &Device, sizes: [usize; FrameStream::COUNT]) -> Result<(), MetalError> {
        let desired = self.buffers.each_ref().map(|buffer| buffer.length());
        let sizes = std::array::from_fn(|index| sizes[index].max(desired[index]));
        check_sizes(&sizes)?;
        if desired == sizes {
            return Ok(());
        }
        for (buffer, size) in self.buffers.iter_mut().zip(sizes) {
            if buffer.length() < size {
                let replacement = allocate(device, size)?;
                self.residency.remove(ProtocolObject::from_ref(&**buffer));
                self.residency.add(ProtocolObject::from_ref(&*replacement));
                *buffer = replacement;
            }
        }
        self.residency.commit();
        Ok(())
    }
}

fn check_sizes(sizes: &[usize; FrameStream::COUNT]) -> Result<(), MetalError> {
    if sizes.iter().copied().sum::<usize>() > MAX_SLOT_BYTES {
        return Err("the frame exceeds the Metal mapped slot capacity".into());
    }
    Ok(())
}

fn allocate(device: &Device, size: usize) -> Result<Buffer, MetalError> {
    let options = MTLResourceOptions::StorageModeShared
        | MTLResourceOptions::CPUCacheModeWriteCombined
        | MTLResourceOptions::HazardTrackingModeUntracked;
    device.newBufferWithLength_options(size.max(16), options).ok_or_else(|| "could not allocate a Metal mapped frame stream".into())
}

struct Lease {
    index: usize,
    epoch: u64,
    pool: MappedPool,
    slot: Option<Box<MappedSlot>>,
    required: [usize; FrameStream::COUNT],
}

impl Lease {
    fn slot(&self) -> &MappedSlot {
        self.slot.as_ref().expect("live Metal mapped lease")
    }

    fn metadata(&mut self) -> &mut MappedMetadata {
        &mut self.slot.as_mut().expect("live Metal mapped lease").metadata
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = self.pool.0.borrow_mut();
        state.lent[self.index] = false;
        if self.epoch != state.epoch {
            return;
        }
        for (high_water, needed) in state.high_water.iter_mut().zip(self.required) {
            *high_water = (*high_water).max(needed.next_power_of_two());
        }
        if !state.pressure {
            let mut slot = self.slot.take().expect("live Metal mapped lease");
            slot.metadata.reset();
            state.slots[self.index] = Some(slot);
        }
    }
}

/// Write-only typed frame streams backed directly by shared Metal memory.
pub struct MappedMetalFrameWriter {
    lease: Lease,
    state: NullFrameWriter,
    destinations: [NonNull<u8>; FrameStream::COUNT],
    lengths: [usize; FrameStream::COUNT],
    overflow: bool,
}

impl MappedMetalFrameWriter {
    /// Seals the frame. A capacity miss returns SizeOverflow and updates the
    /// pool's required capacities when this writer is released.
    pub fn finish(mut self) -> Result<MappedMetalFrame, FrameError> {
        let header = self.seal()?;
        Ok(MappedMetalFrame { header, lease: self.lease })
    }

    fn record<T: Pod>(&mut self, stream: FrameStream, index: u32, value: T) {
        self.block(stream, index as usize, std::slice::from_ref(&value));
    }

    fn block<T: Pod>(&mut self, stream: FrameStream, index: usize, values: &[T]) {
        let count = values.len();
        if !self.reserve(stream, index + count) || count == 0 {
            return;
        }
        self.copy(stream, index, values);
    }

    fn reserve(&mut self, stream: FrameStream, end: usize) -> bool {
        let i = stream as usize;
        let bytes = end * stream.stride() as usize;
        self.lease.required[i] = self.lease.required[i].max(bytes);
        self.overflow |= bytes > self.lengths[i];
        !self.overflow
    }

    fn copy<T: Pod>(&mut self, stream: FrameStream, index: usize, values: &[T]) {
        let i = stream as usize;
        let bytes = cast_slice::<T, u8>(values);
        debug_assert_eq!(size_of::<T>(), stream.stride() as usize);
        let offset = index * size_of::<T>();
        debug_assert!(bytes.len() + offset <= self.lengths[i]);
        // SAFETY: This lease is exclusively writing the initialized source bytes
        // into a checked range. It cannot publish the destination until sealing.
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), self.destinations[i].as_ptr().add(offset), bytes.len()) };
    }
}

impl FrameWriter for MappedMetalFrameWriter {
    fn push_transform(&mut self, value: Transform2D) -> Result<u32, FrameError> {
        let index = self.state.push_transform(value)?;
        self.lease.metadata().push_transform(value);
        self.record(FrameStream::Transform, index, value);
        Ok(index)
    }

    fn push_clip_node(&mut self, value: ClipNode) -> Result<u32, FrameError> {
        let index = self.state.push_clip_node(value)?;
        self.lease.metadata().push_parent(value.parent_id);
        self.record(FrameStream::ClipNode, index, value);
        Ok(index)
    }

    fn push_clip_shape(&mut self, value: ClipShape) -> Result<u32, FrameError> {
        let index = self.state.push_clip_shape(value)?;
        self.record(FrameStream::ClipShape, index, value);
        Ok(index)
    }

    fn push_draw(&mut self, value: DrawItem) -> Result<u32, FrameError> {
        let index = self.state.push_draw(value)?;
        self.lease.metadata().push_draw(index, &value);
        self.record(FrameStream::Draw, index, value);
        Ok(index)
    }

    fn push_param(&mut self, value: ParamRecord) -> Result<u32, FrameError> {
        let index = self.state.push_param(value)?;
        match value {
            ParamRecord::Gradient(value) => self.record(FrameStream::Gradient, index, value),
            ParamRecord::GradientStop(value) => self.record(FrameStream::GradientStop, index, value),
            ParamRecord::Shadow(value) => self.record(FrameStream::Shadow, index, value),
            ParamRecord::VideoColor(value) => self.record(FrameStream::VideoColor, index, value),
        }
        Ok(index)
    }

    fn push_transient_curves(
        &mut self,
        curves: &[QuadraticBezier],
        bands: &[CurveBand],
        indices: &[u32],
    ) -> Result<Range<u32>, FrameError> {
        let range = self.state.push_transient_curves(curves, bands, indices)?;
        let curve_base = self.lease.required[FrameStream::QuadraticBezier as usize] / size_of::<QuadraticBezier>();
        let index_base = self.lease.required[FrameStream::CurveIndex as usize] / size_of::<u32>();
        self.reserve(FrameStream::QuadraticBezier, curve_base + curves.len());
        self.reserve(FrameStream::CurveBand, range.end as usize);
        self.reserve(FrameStream::CurveIndex, index_base + indices.len());

        if !self.overflow {
            self.copy(FrameStream::QuadraticBezier, curve_base, curves);
            for (offset, &band) in bands.iter().enumerate() {
                let rebased = CurveBand { first_index: band.first_index + index_base as u32, ..band };
                self.copy(FrameStream::CurveBand, range.start as usize + offset, std::slice::from_ref(&rebased));
            }
            for (offset, &index) in indices.iter().enumerate() {
                let rebased = index + curve_base as u32;
                self.copy(FrameStream::CurveIndex, index_base + offset, std::slice::from_ref(&rebased));
            }
        }
        Ok(range)
    }

    fn push_pass_op(&mut self, value: PassOp) -> Result<u32, FrameError> {
        let index = self.state.push_pass_op(value.clone())?;
        self.lease.metadata().pass_ops.push(value);
        Ok(index)
    }

    fn push_raster_job(&mut self, value: GlyphRasterJob) -> Result<u32, FrameError> {
        let index = self.state.push_raster_job(value)?;
        self.lease.metadata().raster_jobs.push(value);
        Ok(index)
    }

    fn seal(&mut self) -> Result<FrameHeader, FrameError> {
        let header = self.state.seal()?;
        if self.overflow { Err(FrameError::SizeOverflow) } else { Ok(header) }
    }
}

/// A sealed frame that pins its mapped stream storage through GPU retirement.
pub struct MappedMetalFrame {
    header: FrameHeader,
    lease: Lease,
}

impl MappedMetalFrame {
    pub fn header(&self) -> &FrameHeader {
        &self.header
    }

    pub(super) fn matches_queue(&self, context: &GpuContext) -> bool {
        self.lease.pool.0.borrow().queue_id == context.submit_queue_id()
    }

    pub(super) fn residence(&self) -> &ProtocolObject<dyn MTLResidencySet> {
        self.lease.slot().residency.set()
    }

    pub(super) fn streams(&self) -> Streams {
        Streams { addresses: self.lease.slot().buffers.each_ref().map(|buffer| buffer.gpuAddress()), _pad: 0 }
    }

    pub(super) fn data(&self) -> FrameData<'_> {
        FrameData::mapped(&self.header, &self.lease.slot().metadata)
    }
}
