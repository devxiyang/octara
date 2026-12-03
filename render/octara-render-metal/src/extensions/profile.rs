use crate::{
    MetalError,
    submit::{RenderProfile, SubmitBackend, metal4::counters::Counters},
    target::Device,
};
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
    samples: Samples,
    hook: Box<dyn GpuProfilerHook>,
    baseline: [u64; 2],
    compute_mask: Cell<u8>,
    render_passes: Cell<usize>,
    prepare_raster: Cell<bool>,
}

enum Samples {
    Metal3(Retained<ProtocolObject<dyn MTLCounterSampleBuffer>>),
    Metal4 { counters: Counters, timebase: MachTimebase },
}

#[derive(Clone, Copy)]
#[repr(C)]
struct MachTimebase {
    numerator: u32,
    denominator: u32,
}

enum TimestampScale {
    Calibrated(f64),
    Mach(MachTimebase),
}

impl Profiler {
    pub(crate) fn new(device: &Device, backend: SubmitBackend, hook: Box<dyn GpuProfilerHook>) -> Result<Self, MetalError> {
        let samples = match backend {
            SubmitBackend::Metal3 => Samples::Metal3(legacy_counters(device)?),
            SubmitBackend::Metal4 => Samples::Metal4 { counters: Counters::new(device, SAMPLE_COUNT)?, timebase: MachTimebase::current()? },
        };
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
        if matches!(self.samples, Samples::Metal3(_)) {
            self.baseline = clocks(device);
        }
        self.compute_mask.set(0);
        self.render_passes.set(0);
        self.prepare_raster.set(false);
    }

    pub(crate) fn compute(&self, desc: &MTLComputePassDescriptor, stage: Stage) {
        let Samples::Metal3(samples) = &self.samples else { return };
        let Some(index) = self.compute_index(stage) else { return };
        let attachment = unsafe { desc.sampleBufferAttachments().objectAtIndexedSubscript(0) };
        attachment.setSampleBuffer(Some(samples));
        unsafe {
            attachment.setStartOfEncoderSampleIndex(index);
            attachment.setEndOfEncoderSampleIndex(index + 1);
        }
    }

    pub(crate) fn render(&self, desc: &MTLRenderPassDescriptor) {
        self.attach_render(desc, RenderProfile::Color);
    }

    pub(crate) fn prepare_raster(&self, desc: &MTLRenderPassDescriptor) {
        self.attach_render(desc, RenderProfile::Glyphs);
    }

    fn attach_render(&self, desc: &MTLRenderPassDescriptor, stage: RenderProfile) {
        let Samples::Metal3(samples) = &self.samples else { return };
        let Some(index) = self.render_index(stage) else { return };
        let attachment = unsafe { desc.sampleBufferAttachments().objectAtIndexedSubscript(0) };
        attachment.setSampleBuffer(Some(samples));
        unsafe {
            attachment.setStartOfVertexSampleIndex(index);
            attachment.setEndOfVertexSampleIndex(index + 1);
            attachment.setStartOfFragmentSampleIndex(index + 2);
            attachment.setEndOfFragmentSampleIndex(index + 3);
        }
    }

    fn compute_index(&self, stage: Stage) -> Option<usize> {
        let index = stage as usize;
        let mask = 1 << (index / 2);
        if self.compute_mask.get() & mask != 0 {
            return None;
        }
        self.compute_mask.set(self.compute_mask.get() | mask);
        Some(index)
    }

    fn render_index(&self, stage: RenderProfile) -> Option<usize> {
        match stage {
            RenderProfile::Color => {
                let count = self.render_passes.get();
                if count == MAX_RENDER_PASSES {
                    return None;
                }
                self.render_passes.set(count + 1);
                Some(RENDER + count * 4)
            }
            RenderProfile::Glyphs => {
                self.prepare_raster.set(true);
                Some(PREPARE_RASTER)
            }
        }
    }

    pub(crate) fn modern_compute(&self, stage: Stage) -> Option<(&Counters, usize)> {
        let Samples::Metal4 { counters, .. } = &self.samples else { return None };
        Some((counters, self.compute_index(stage)?))
    }

    pub(crate) fn modern_render(&self, stage: RenderProfile) -> Option<(&Counters, usize)> {
        let Samples::Metal4 { counters, .. } = &self.samples else { return None };
        Some((counters, self.render_index(stage)?))
    }

    pub(crate) fn complete(&mut self, device: &Device, frame: u64, slab: SlabStats, residency: ResidencyStats) {
        let scale = match &self.samples {
            Samples::Metal3(_) => {
                let end = clocks(device);
                let cpu = end[0].saturating_sub(self.baseline[0]);
                let gpu = end[1].saturating_sub(self.baseline[1]);
                if gpu == 0 {
                    return;
                }
                TimestampScale::Calibrated(cpu as f64 / gpu as f64)
            }
            Samples::Metal4 { timebase, .. } => TimestampScale::Mach(*timebase),
        };
        let elapsed = |begin: u64, end: u64| {
            if begin == u64::MAX || end == u64::MAX {
                return 0;
            }
            let ticks = end.saturating_sub(begin);
            match scale {
                TimestampScale::Calibrated(factor) => (ticks as f64 * factor) as u64,
                TimestampScale::Mach(timebase) => timebase.nanoseconds(ticks),
            }
        };
        let compute = |stage: Stage| {
            let index = stage as usize;
            if self.compute_mask.get() & (1 << (index / 2)) == 0 {
                return 0;
            }
            let [begin, end] = self.samples.read::<2>(index);
            elapsed(begin, end)
        };
        let raster = |index| {
            let samples = self.samples.read::<4>(index);
            let (begin, end) = samples.as_chunks::<2>().0.iter().fold((u64::MAX, 0), |(first, last), &[begin, end]| {
                if begin == u64::MAX || end == u64::MAX { (first, last) } else { (first.min(begin), last.max(end)) }
            });
            elapsed(begin, end)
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

impl Samples {
    fn read<const N: usize>(&self, index: usize) -> [u64; N] {
        let mut output = [u64::MAX; N];
        match self {
            Self::Metal3(samples) => {
                // The submission retired before the CPU resolves any of its timestamps.
                if let Some(data) = unsafe { samples.resolveCounterRange(NSRange::new(index, N)) } {
                    let words = unsafe { data.as_bytes_unchecked() }.as_chunks::<8>().0;
                    for (out, &word) in output.iter_mut().zip(words) {
                        *out = u64::from_ne_bytes(word);
                    }
                }
            }
            Self::Metal4 { counters, .. } => counters.read(index, &mut output),
        }
        output
    }
}

impl MachTimebase {
    fn current() -> Result<Self, MetalError> {
        let mut timebase = Self { numerator: 0, denominator: 0 };
        // libSystem initializes the two fields of mach_timebase_info_data_t.
        let result = unsafe { mach_timebase_info(&mut timebase) };
        if result != 0 || timebase.numerator == 0 || timebase.denominator == 0 {
            return Err("Could not determine the Metal 4 timestamp scale".into());
        }
        Ok(timebase)
    }

    fn nanoseconds(self, ticks: u64) -> u64 {
        // Precise Metal 4 heap timestamps use the mach_absolute_time clock.
        let nanoseconds = u128::from(ticks) * u128::from(self.numerator) / u128::from(self.denominator);
        u64::try_from(nanoseconds).unwrap_or(u64::MAX)
    }
}

unsafe extern "C" {
    fn mach_timebase_info(timebase: *mut MachTimebase) -> core::ffi::c_int;
}

fn legacy_counters(device: &Device) -> Result<Retained<ProtocolObject<dyn MTLCounterSampleBuffer>>, MetalError> {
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
    device.newCounterSampleBufferWithDescriptor_error(&desc).map_err(|error| error.to_string().into())
}

fn clocks(device: &Device) -> [u64; 2] {
    let (mut cpu, mut gpu) = (0, 0);
    // Metal writes a synchronized CPU/GPU clock pair to the two provided outputs.
    unsafe { device.sampleTimestamps_gpuTimestamp(NonNull::from(&mut cpu), NonNull::from(&mut gpu)) };
    [cpu, gpu]
}
