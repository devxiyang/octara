//! Lazy private Metal allocations for a large backdrop's painter prefix and Dual Kawase filter.

use crate::{
    MetalError,
    residency::Residency,
    target::{Command, Device, Encoder, Library, Texture},
};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::*;
use std::ptr::NonNull;

type Heap = ProtocolObject<dyn MTLHeap>;
type Fence = ProtocolObject<dyn MTLFence>;
type ComputePipeline = Retained<ProtocolObject<dyn MTLComputePipelineState>>;

pub(crate) struct Kawase {
    down: ComputePipeline,
    up: ComputePipeline,
}

impl Kawase {
    pub(crate) fn new(device: &Device, library: &Library) -> Result<Self, MetalError> {
        let pipeline = |name| {
            let function = library.newFunctionWithName(&NSString::from_str(name)).ok_or("Missing Metal Kawase shader")?;
            device.newComputePipelineStateWithFunction_error(&function).map_err(|error| MetalError::from(error.to_string()))
        };
        Ok(Self { down: pipeline("octara_kawase_down")?, up: pipeline("octara_kawase_up")? })
    }
}

#[derive(Default)]
pub(super) struct LargeBlur {
    memory: Option<BlurMemory>,
    resident: bool,
}

struct BlurMemory {
    heap: Retained<Heap>,
    target: Texture,
    half: Retained<MTLTextureDescriptor>,
    quarter: Retained<MTLTextureDescriptor>,
    fence: Retained<Fence>,
}

impl LargeBlur {
    pub(super) fn prepare(
        &mut self,
        device: &Device,
        residency: &mut Residency,
        target: &ProtocolObject<dyn MTLTexture>,
    ) -> Result<(), MetalError> {
        let dims = [target.width(), target.height()];
        let format = target.pixelFormat();
        let needs_heap = self
            .memory
            .as_ref()
            .is_none_or(|memory| [memory.target.width(), memory.target.height()] != dims || memory.target.pixelFormat() != format);
        if needs_heap {
            let next = BlurMemory::new(device, dims, format)?;
            if let Some(previous) = self.memory.replace(next)
                && self.resident
            {
                residency.remove(ProtocolObject::from_ref(&*previous.heap));
            }
            self.resident = false;
        }
        if !self.resident {
            let memory = self.memory.as_ref().expect("large backdrop allocation");
            // The scene is drawn again on resume. A discarded heap needs no restoration upload.
            memory.heap.setPurgeableState(MTLPurgeableState::NonVolatile);
            residency.add(ProtocolObject::from_ref(&*memory.heap));
            residency.commit();
            self.resident = true;
        }
        Ok(())
    }

    pub(super) fn make_volatile(&mut self, residency: &mut Residency) {
        if self.resident {
            let memory = self.memory.as_ref().expect("resident backdrop heap");
            residency.remove(ProtocolObject::from_ref(&*memory.heap));
            residency.commit();
            memory.heap.setPurgeableState(MTLPurgeableState::Volatile);
            self.resident = false;
        }
    }

    pub(super) fn bytes(&self) -> usize {
        self.memory.as_ref().map_or(0, |memory| memory.heap.size())
    }

    pub(super) fn state(&self) -> Option<MTLPurgeableState> {
        Some(self.memory.as_ref()?.heap.setPurgeableState(MTLPurgeableState::KeepCurrent))
    }

    pub(super) fn target(&self) -> &Texture {
        &self.memory.as_ref().expect("large backdrop render target").target
    }

    pub(super) fn fence(&self) -> &Fence {
        &self.memory.as_ref().expect("large backdrop fence").fence
    }

    pub(super) fn end_prefix(&self, pass: &Encoder, sampled: Option<Texture>, tile: bool) {
        let stages = if tile { MTLRenderStages::Fragment | MTLRenderStages::Tile } else { MTLRenderStages::Fragment };
        pass.updateFence_afterStages(self.fence(), stages);
        pass.endEncoding();
        if let Some(sampled) = sampled {
            // No later draw uses this allocation. The next encoder waits for the
            // fence before overwriting any of its aliased bytes.
            unsafe { sampled.makeAliasable() };
        }
    }

    pub(super) fn filter(&self, command: &Command, pipelines: &Kawase, radius: f32) -> Result<Texture, MetalError> {
        let memory = self.memory.as_ref().expect("resident large backdrop heap");
        let texture = |descriptor| memory.heap.newTextureWithDescriptor(descriptor).ok_or("Could not allocate a Metal blur level");
        let half = texture(&memory.half)?;
        let quarter = texture(&memory.quarter)?;
        let tap = radius.clamp(12.0, 256.0) / 8.0;
        dispatch(command, &pipelines.down, &memory.fence, &memory.target, &half, tap)?;
        dispatch(command, &pipelines.down, &memory.fence, &half, &quarter, tap)?;
        // The half-resolution destination can reuse the initial half level.
        unsafe { half.makeAliasable() };
        let restored = texture(&memory.half)?;
        dispatch(command, &pipelines.up, &memory.fence, &quarter, &restored, tap)?;
        // The quarter level has no consumers after the upsample dispatch.
        unsafe { quarter.makeAliasable() };
        Ok(restored)
    }
}

impl BlurMemory {
    fn new(device: &Device, [width, height]: [usize; 2], format: MTLPixelFormat) -> Result<Self, MetalError> {
        let down = |factor| {
            descriptor(
                MTLPixelFormat::RGBA16Float,
                width.div_ceil(factor),
                height.div_ceil(factor),
                MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite,
            )
        };
        let full = descriptor(format, width, height, MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
        let half = down(2);
        let quarter = down(4);
        let mut bytes = 0usize;
        for descriptor in [&full, &half, &quarter] {
            let info = device.heapTextureSizeAndAlignWithDescriptor(descriptor);
            bytes = bytes.checked_add(info.size).and_then(|size| size.checked_add(info.align)).ok_or("Metal blur heap size overflowed")?;
        }
        let config = MTLHeapDescriptor::new();
        config.setStorageMode(MTLStorageMode::Private);
        config.setHazardTrackingMode(MTLHazardTrackingMode::Untracked);
        config.setSize(bytes);
        let heap = device.newHeapWithDescriptor(&config).ok_or("Could not allocate the window's Metal backdrop heap")?;
        let target = heap.newTextureWithDescriptor(&full).ok_or("Could not allocate the stored Metal painter prefix")?;
        let fence = device.newFence().ok_or("Could not allocate a Metal backdrop fence")?;
        Ok(Self { heap, target, half, quarter, fence })
    }
}

fn descriptor(format: MTLPixelFormat, width: usize, height: usize, usage: MTLTextureUsage) -> Retained<MTLTextureDescriptor> {
    let desc = unsafe { MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(format, width, height, false) };
    desc.setStorageMode(MTLStorageMode::Private);
    desc.setHazardTrackingMode(MTLHazardTrackingMode::Untracked);
    desc.setUsage(usage);
    desc
}

fn dispatch(
    command: &Command,
    pipeline: &ComputePipeline,
    fence: &Fence,
    source: &Texture,
    destination: &Texture,
    tap: f32,
) -> Result<(), MetalError> {
    let encoder = command.computeCommandEncoder().ok_or("Could not encode a Metal blur level")?;
    encoder.waitForFence(fence);
    encoder.setComputePipelineState(pipeline);
    unsafe {
        encoder.setTexture_atIndex(Some(source), 0);
        encoder.setTexture_atIndex(Some(destination), 1);
        encoder.setBytes_length_atIndex(NonNull::from_ref(&tap).cast(), size_of::<f32>(), 0);
    }
    let threads = MTLSize { width: destination.width(), height: destination.height(), depth: 1 };
    encoder.dispatchThreads_threadsPerThreadgroup(threads, MTLSize { width: 8, height: 8, depth: 1 });
    encoder.updateFence(fence);
    encoder.endEncoding();
    Ok(())
}

#[cfg(test)]
mod tests;
