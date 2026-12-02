//! Lazy private Metal allocations for a large backdrop's painter prefix and Dual Kawase filter.

use crate::{
    MetalError,
    extensions::ProfileStage,
    residency::Residency,
    submit::{ComputeEncoder, FrameEncoder, RenderEncoder},
    target::{Device, Library, Texture},
};
use bytemuck::bytes_of;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::*;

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
    transient_views: Vec<Texture>,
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

    pub(super) fn retire(&mut self, residency: &mut Residency, purge: bool) {
        self.transient_views.clear();
        if purge && self.resident {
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

    pub(super) fn end_prefix(&mut self, pass: impl RenderEncoder, sampled: Option<Texture>, tile: bool) {
        let stages = if tile { MTLRenderStages::Fragment | MTLRenderStages::Tile } else { MTLRenderStages::Fragment };
        pass.update_fence(self.fence(), stages);
        pass.finish();
        if let Some(sampled) = sampled {
            // No later draw uses this allocation. The next encoder waits for the
            // fence before overwriting any of its aliased bytes.
            unsafe { sampled.makeAliasable() };
            self.transient_views.push(sampled);
        }
    }

    pub(super) fn filter(&mut self, command: &impl FrameEncoder, pipelines: &Kawase, radius: f32) -> Result<Texture, MetalError> {
        let memory = self.memory.as_ref().expect("resident large backdrop heap");
        let texture = |descriptor| memory.heap.newTextureWithDescriptor(descriptor).ok_or("Could not allocate a Metal blur level");
        let half = texture(&memory.half)?;
        let quarter = texture(&memory.quarter)?;
        let tap = radius.clamp(12.0, 256.0) / 8.0;
        dispatch(command, &pipelines.down, &memory.fence, &memory.target, &half, tap)?;
        dispatch(command, &pipelines.down, &memory.fence, &half, &quarter, tap)?;
        // The half-resolution destination can reuse the initial half level.
        unsafe { half.makeAliasable() };
        // The heap owns the aliased storage. The window owns the texture views
        // until completion because Metal 4 only records their resource IDs.
        self.transient_views.push(half);
        let restored = texture(&memory.half)?;
        dispatch(command, &pipelines.up, &memory.fence, &quarter, &restored, tap)?;
        // The quarter level has no consumers after the upsample dispatch.
        unsafe { quarter.makeAliasable() };
        self.transient_views.push(quarter);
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
    command: &impl FrameEncoder,
    pipeline: &ComputePipeline,
    fence: &Fence,
    source: &Texture,
    destination: &Texture,
    tap: f32,
) -> Result<(), MetalError> {
    let encoder = command.compute(None, ProfileStage::Prepare)?;
    encoder.wait_fence(fence);
    encoder.set_pipeline(pipeline);
    encoder.set_texture(0, source);
    encoder.set_texture(1, destination);
    encoder.set_bytes(0, bytes_of(&tap));
    let threads = MTLSize { width: destination.width(), height: destination.height(), depth: 1 };
    encoder.dispatch_threads(threads, MTLSize { width: 8, height: 8, depth: 1 });
    encoder.update_fence(fence);
    encoder.finish();
    Ok(())
}

#[cfg(test)]
mod tests;
