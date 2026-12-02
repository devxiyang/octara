use crate::{MetalError, target::Device};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSRange;
use objc2_metal::*;
use octara_render::extensions::{FrameGpuTimings, GpuProfilerHook, ResidencyStats, SlabStats};
use std::{cell::Cell, ptr::NonNull};

const RENDER: usize = 8;
const MAX_RENDER_PASSES: usize = 16;
const PREPARE_RASTER: usize = RENDER + MAX_RENDER_PASSES * 4;
const SAMPLE_COUNT: usize = PREPARE_RASTER + 4;

#[derive(Clone, Copy)]
pub(crate) enum Stage {
    Motion = 0,
    Expand = 2,
    Cull = 4,
    Prepare = 6,
}

pub(crate) struct Profiler {
    samples: Retained<ProtocolObject<dyn MTLCounterSampleBuffer>>,
    hook: Box<dyn GpuProfilerHook>,
    baseline: [u64; 2],
    compute_mask: Cell<u8>,
    render_passes: Cell<usize>,
    prepare_raster: Cell<bool>,
}

impl Profiler {
    pub(crate) fn new(device: &Device, hook: Box<dyn GpuProfilerHook>) -> Result<Self, MetalError> {
        if !device.supportsCounterSampling(MTLCounterSamplingPoint::AtStageBoundary) {
            return Err("The Metal GPU does not support stage-boundary counters".into());
        }
        let sets = device.counterSets().ok_or("The Metal GPU reports no counter sets")?;
        // Metal's common counter names are initialized for the life of the framework.
        let timestamp_name = unsafe { MTLCommonCounterSetTimestamp };
        let counter =
            sets.iter().find(|set| set.name().isEqualToString(timestamp_name)).ok_or("The Metal GPU reports no timestamp counter set")?;
        let desc = MTLCounterSampleBufferDescriptor::new();
        desc.setCounterSet(Some(&counter));
        desc.setStorageMode(MTLStorageMode::Shared);
        unsafe { desc.setSampleCount(SAMPLE_COUNT) };
        let samples = device.newCounterSampleBufferWithDescriptor_error(&desc).map_err(|error| error.to_string())?;
        Ok(Self {
            samples,
            hook,
            baseline: [0; 2],
            compute_mask: Cell::new(0),
            render_passes: Cell::new(0),
            prepare_raster: Cell::new(false),
        })
    }

    pub(crate) fn start(&mut self, device: &Device) {
        self.baseline = clocks(device);
        self.compute_mask.set(0);
        self.render_passes.set(0);
        self.prepare_raster.set(false);
    }

    pub(crate) fn compute(&self, desc: &MTLComputePassDescriptor, stage: Stage) {
        let index = stage as usize;
        let mask = 1 << (index / 2);
        if self.compute_mask.get() & mask != 0 {
            return;
        }
        self.compute_mask.set(self.compute_mask.get() | mask);
        let attachment = unsafe { desc.sampleBufferAttachments().objectAtIndexedSubscript(0) };
        attachment.setSampleBuffer(Some(&self.samples));
        unsafe {
            attachment.setStartOfEncoderSampleIndex(index);
            attachment.setEndOfEncoderSampleIndex(index + 1);
        }
    }

    pub(crate) fn render(&self, desc: &MTLRenderPassDescriptor) {
        let count = self.render_passes.get();
        if count == MAX_RENDER_PASSES {
            return;
        }
        self.render_passes.set(count + 1);
        self.attach_render(desc, RENDER + count * 4);
    }

    pub(crate) fn prepare_raster(&self, desc: &MTLRenderPassDescriptor) {
        self.prepare_raster.set(true);
        self.attach_render(desc, PREPARE_RASTER);
    }

    fn attach_render(&self, desc: &MTLRenderPassDescriptor, index: usize) {
        let attachment = unsafe { desc.sampleBufferAttachments().objectAtIndexedSubscript(0) };
        attachment.setSampleBuffer(Some(&self.samples));
        unsafe {
            attachment.setStartOfVertexSampleIndex(index);
            attachment.setEndOfVertexSampleIndex(index + 1);
            attachment.setStartOfFragmentSampleIndex(index + 2);
            attachment.setEndOfFragmentSampleIndex(index + 3);
        }
    }

    pub(crate) fn complete(&mut self, device: &Device, frame: u64, slab: SlabStats, residency: ResidencyStats) {
        let end = clocks(device);
        let cpu = end[0].saturating_sub(self.baseline[0]);
        let gpu = end[1].saturating_sub(self.baseline[1]);
        if gpu == 0 {
            return;
        }
        let factor = cpu as f64 / gpu as f64;
        let reading = |index, length| unsafe { self.samples.resolveCounterRange(NSRange::new(index, length)) };
        let elapsed = |bytes: &[u8]| {
            let (samples, _) = bytes.as_chunks::<8>();
            let mut entries = samples.iter().copied().map(u64::from_ne_bytes);
            let begin = entries.next().unwrap_or(0);
            let end = entries.next().unwrap_or(0);
            if begin == u64::MAX || end == u64::MAX {
                return 0;
            }
            (end.saturating_sub(begin) as f64 * factor) as u64
        };
        let compute = |stage: Stage| {
            let index = stage as usize;
            if self.compute_mask.get() & (1 << (index / 2)) == 0 {
                return 0;
            }
            reading(index, 2).map_or(0, |data| elapsed(unsafe { data.as_bytes_unchecked() }))
        };
        let raster = |index| {
            reading(index, 4).map_or(0, |data| {
                let samples = unsafe { data.as_bytes_unchecked() };
                let (intervals, _) = samples.as_chunks::<16>();
                let (begin, end) = intervals.iter().fold((u64::MAX, 0), |(first, last), interval| {
                    let (timestamps, _) = interval.as_chunks::<8>();
                    let begin = u64::from_ne_bytes(timestamps[0]);
                    let end = u64::from_ne_bytes(timestamps[1]);
                    if begin == u64::MAX || end == u64::MAX { (first, last) } else { (first.min(begin), last.max(end)) }
                });
                (end.saturating_sub(begin) as f64 * factor) as u64
            })
        };
        let render_ns = (0..self.render_passes.get()).map(|pass| raster(RENDER + pass * 4)).sum();
        let raster_ns = if self.prepare_raster.get() { raster(PREPARE_RASTER) } else { 0 };
        self.hook.record(
            frame,
            FrameGpuTimings {
                motion_ns: compute(Stage::Motion),
                expand_ns: compute(Stage::Expand),
                cull_ns: compute(Stage::Cull),
                prepare_ns: compute(Stage::Prepare) + raster_ns,
                render_ns,
            },
            slab,
            residency,
        );
    }
}

fn clocks(device: &Device) -> [u64; 2] {
    let (mut cpu, mut gpu) = (0, 0);
    // Metal writes a synchronized CPU/GPU clock pair to the two provided outputs.
    unsafe { device.sampleTimestamps_gpuTimestamp(NonNull::from(&mut cpu), NonNull::from(&mut gpu)) };
    [cpu, gpu]
}
