//! Hardware timestamp sampling for Metal 4 logical compute and render phases.

use crate::{MetalError, target::Device};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSRange;
use objc2_metal::*;

#[derive(Clone)]
pub(crate) struct Counters {
    heap: Retained<ProtocolObject<dyn MTL4CounterHeap>>,
}

impl Counters {
    pub(crate) fn new(device: &Device, count: usize) -> Result<Self, MetalError> {
        let descriptor = MTL4CounterHeapDescriptor::new();
        descriptor.setType(MTL4CounterHeapType::Timestamp);
        // Each logical stage uses an assigned pair of indices within this count.
        unsafe { descriptor.setCount(count) };
        let heap = device.newCounterHeapWithDescriptor_error(&descriptor).map_err(|error| error.to_string())?;
        Ok(Self { heap })
    }

    pub(super) fn compute(&self, encoder: &ProtocolObject<dyn MTL4ComputeCommandEncoder>, index: usize) {
        assert!(index < self.heap.count());
        // The heap is persistent for its recording slot and this index is in bounds.
        unsafe { encoder.writeTimestampWithGranularity_intoHeap_atIndex(MTL4TimestampGranularity::Precise, &self.heap, index) };
    }

    pub(super) fn render(&self, encoder: &ProtocolObject<dyn MTL4RenderCommandEncoder>, stages: MTLRenderStages, index: usize) {
        assert!(index < self.heap.count());
        // This render stage samples the same heap as the logical compute passes.
        unsafe {
            encoder.writeTimestampWithGranularity_afterStage_intoHeap_atIndex(MTL4TimestampGranularity::Precise, stages, &self.heap, index)
        };
    }

    pub(crate) fn read(&self, start: usize, output: &mut [u64]) {
        assert!(start + output.len() <= self.heap.count());
        // The caller retires the command before resolving the heap into CPU memory.
        let samples = unsafe { self.heap.resolveCounterRange(NSRange::new(start, output.len())) };
        output.fill(u64::MAX);
        if let Some(samples) = samples {
            let (words, _) = unsafe { samples.as_bytes_unchecked() }.as_chunks::<8>();
            for (out, &word) in output.iter_mut().zip(words) {
                *out = u64::from_ne_bytes(word);
            }
        }
    }
}
