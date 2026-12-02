//! Shared device glyph outlines and GPU-rasterized coverage atlas.

mod outlines;
mod pressure;

pub(crate) use outlines::{GlyphBuffers, OutlineCache};
pub(crate) use pressure::{GlyphRead, GlyphWindow};

use std::{
    ptr::NonNull,
    sync::{Arc, Mutex},
};

use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::*;
use octara_model::memory::MemoryPressure;
use octara_render::abi::SceneRootPush;

use crate::{
    MetalError,
    extensions::{ProfileStage, Profiler},
    residency::Residency,
    target::{self, Buffer, Command, Device, Library, Queue},
};

use pressure::AtlasLifetime;

const ATLAS_SIDE: usize = 2048;
const ATLAS_CELL: usize = 64;
const ATLAS_SLICES: usize = 4;
const ATLAS_SLOTS_PER_SLICE: usize = (ATLAS_SIDE / ATLAS_CELL).pow(2);
const ATLAS_SLOTS: usize = ATLAS_SLOTS_PER_SLICE * ATLAS_SLICES;
const GLYPH_THREADS: usize = 64;
const DRAW_OFFSET: usize = 16;

type Compute = Retained<ProtocolObject<dyn MTLComputePipelineState>>;
type Render = Retained<ProtocolObject<dyn MTLRenderPipelineState>>;

pub(crate) struct GlyphStage {
    pub(crate) outlines: Mutex<OutlineCache>,
    pub(crate) queue: Retained<Queue>,
    atlas: Arc<AtlasLifetime>,
    texture_fence: Retained<ProtocolObject<dyn MTLFence>>,
    map: Buffer,
    slots: Buffer,
    state: Buffer,
    begin: Compute,
    requests: Compute,
    allocate: Compute,
    raster: Render,
    _residency: Mutex<Residency>,
}

// The mutable metadata has GPU-only access after initialization, and its
// tracked bindings order accesses from different windows on the shared queue.
unsafe impl Send for GlyphStage {}
unsafe impl Sync for GlyphStage {}

pub(crate) struct GlyphWork {
    commands: Buffer,
    jobs: Buffer,
    pub(crate) outlines: usize,
}

impl GlyphWork {
    pub(crate) fn new(device: &Device, residency: &mut Residency) -> Result<Self, MetalError> {
        let commands = target::gpu_buffer(device, 48)?;
        let jobs = target::gpu_buffer(device, ATLAS_SLOTS * size_of::<[u32; 2]>())?;
        for buffer in [&commands, &jobs] {
            residency.add(ProtocolObject::from_ref(&**buffer));
        }
        residency.commit();
        Ok(Self { commands, jobs, outlines: 0 })
    }
}

impl GlyphStage {
    pub(crate) fn new(device: &Device, queue: Retained<Queue>, library: &Library) -> Result<Self, MetalError> {
        let mut residency = Residency::new(device, Some(queue.clone()), "Octara glyph atlas residency")?;
        let texture_fence = device.newFence().ok_or("Could not allocate the glyph atlas fence")?;
        let map = tracked_buffer(device, outlines::OUTLINE_CAPACITY * 16)?;
        let slots = tracked_buffer(device, ATLAS_SLOTS * 8)?;
        let state = tracked_buffer(device, 16)?;
        for buffer in [&map, &slots, &state] {
            residency.add(ProtocolObject::from_ref(&**buffer));
        }
        let function = |name: &str| {
            library.newFunctionWithName(&NSString::from_str(name)).ok_or_else(|| MetalError::from(format!("Missing Metal shader {name}")))
        };
        let compute = |name| -> Result<Compute, MetalError> {
            let kernel = function(name)?;
            device.newComputePipelineStateWithFunction_error(&kernel).map_err(|error| error.to_string().into())
        };
        let vertex = function("glyph_raster_vertex")?;
        let fragment = function("glyph_raster_fragment")?;
        let raster_desc = MTLRenderPipelineDescriptor::new();
        // The atlas indirect arguments always draw a triangle list.
        unsafe { raster_desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass::Triangle) };
        raster_desc.setVertexFunction(Some(&vertex));
        raster_desc.setFragmentFunction(Some(&fragment));
        unsafe { raster_desc.colorAttachments().objectAtIndexedSubscript(0) }.setPixelFormat(MTLPixelFormat::R8Unorm);
        let raster = device.newRenderPipelineStateWithDescriptor_error(&raster_desc).map_err(|error| error.to_string())?;
        residency.commit();
        let initial = queue.commandBuffer().ok_or("Could not initialize the Metal glyph atlas fence")?;
        let blit = initial.blitCommandEncoder().ok_or("Could not record the Metal glyph atlas fence")?;
        blit.updateFence(&texture_fence);
        blit.endEncoding();
        initial.commit();

        Ok(Self {
            outlines: Mutex::new(OutlineCache::default()),
            queue,
            atlas: AtlasLifetime::new(),
            texture_fence,
            map,
            slots,
            state,
            begin: compute("glyph_begin")?,
            requests: compute("glyph_requests")?,
            allocate: compute("glyph_allocate")?,
            raster,
            _residency: Mutex::new(residency),
        })
    }

    pub(crate) fn window(&self) -> GlyphWindow {
        self.atlas.window()
    }

    pub(crate) fn set_memory_pressure(&self, pressure: MemoryPressure) {
        self.atlas.pressure(pressure);
    }

    pub(crate) fn atlas_bytes(&self) -> usize {
        self.atlas.bytes()
    }

    pub(crate) fn encode(
        &self,
        command: &Command,
        root: &Buffer,
        work: &GlyphWork,
        culling: &ProtocolObject<dyn MTLFence>,
        profiler: Option<&Profiler>,
        outlines: &Arc<GlyphBuffers>,
    ) -> Result<GlyphRead, MetalError> {
        let slices = work.outlines.saturating_mul(10).div_ceil(ATLAS_SLOTS_PER_SLICE * 9).clamp(1, ATLAS_SLICES);
        let lease = self.atlas.acquire(&self.queue.device(), &self.queue, slices, outlines)?;
        let push = SceneRootPush { scene_root_ptr: root.gpuAddress() };
        let compute = if let Some(profiler) = profiler {
            let desc = MTLComputePassDescriptor::computePassDescriptor();
            profiler.compute(&desc, ProfileStage::Prepare);
            command.computeCommandEncoderWithDescriptor(&desc)
        } else {
            command.computeCommandEncoder()
        }
        .ok_or("Could not begin Metal glyph maintenance")?;
        compute.waitForFence(culling);
        compute.setComputePipelineState(&self.begin);
        unsafe {
            compute.setBytes_length_atIndex(NonNull::from_ref(&push).cast(), size_of::<SceneRootPush>(), 0);
            compute.setBuffer_offset_atIndex(Some(&work.commands), 0, 1);
            compute.setBuffer_offset_atIndex(Some(&self.state), 0, 2);
            let configuration = [lease.generation, lease.slot_count()];
            compute.setBytes_length_atIndex(NonNull::from_ref(&configuration).cast(), size_of::<[u32; 2]>(), 3);
        }
        compute.dispatchThreadgroups_threadsPerThreadgroup(size(1), size(1));

        compute.memoryBarrierWithScope(MTLBarrierScope::Buffers);
        compute.setComputePipelineState(&self.requests);
        unsafe {
            compute.setBuffer_offset_atIndex(Some(&self.map), 0, 2);
            compute.setBuffer_offset_atIndex(Some(&self.slots), 0, 3);
            compute.setBuffer_offset_atIndex(Some(&work.jobs), 0, 4);
            compute.dispatchThreadgroupsWithIndirectBuffer_indirectBufferOffset_threadsPerThreadgroup(
                &work.commands,
                0,
                size(GLYPH_THREADS),
            );
        }
        compute.memoryBarrierWithScope(MTLBarrierScope::Buffers);
        compute.setComputePipelineState(&self.allocate);
        unsafe { compute.setBuffer_offset_atIndex(Some(&self.state), 0, 5) };
        compute.dispatchThreadgroups_threadsPerThreadgroup(size(1), size(GLYPH_THREADS));
        compute.endEncoding();

        let pass = MTLRenderPassDescriptor::renderPassDescriptor();
        if let Some(profiler) = profiler {
            profiler.prepare_raster(&pass);
        }
        pass.setRenderTargetArrayLength(lease.allocation.slices);
        let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        color.setTexture(Some(&lease.allocation.texture));
        color.setLoadAction(MTLLoadAction::Load);
        color.setStoreAction(MTLStoreAction::Store);
        let raster = command.renderCommandEncoderWithDescriptor(&pass).ok_or("Could not begin the Metal glyph atlas pass")?;
        raster.waitForFence_beforeStages(&self.texture_fence, MTLRenderStages::Fragment);
        raster.setRenderPipelineState(&self.raster);
        unsafe {
            raster.setVertexBytes_length_atIndex(NonNull::from_ref(&push).cast(), size_of::<SceneRootPush>(), 0);
            raster.setVertexBuffer_offset_atIndex(Some(&work.jobs), 0, 1);
            raster.drawPrimitives_indirectBuffer_indirectBufferOffset(MTLPrimitiveType::Triangle, &work.commands, DRAW_OFFSET);
        }
        raster.updateFence_afterStages(&self.texture_fence, MTLRenderStages::Fragment);
        raster.endEncoding();
        Ok(lease)
    }

    pub(crate) fn bind(&self, pass: &ProtocolObject<dyn MTLRenderCommandEncoder>, lease: &GlyphRead) {
        // The atlas lives in an argument buffer inherited by indirect commands. The fence orders its
        // accesses across consecutive encoders on the shared queue.
        pass.waitForFence_beforeStages(&self.texture_fence, MTLRenderStages::Fragment);
        unsafe {
            pass.setVertexBuffer_offset_atIndex(Some(&self.map), 0, 2);
            pass.setVertexBytes_length_atIndex(NonNull::from_ref(&lease.generation).cast(), size_of::<u32>(), 3);
            pass.setFragmentBuffer_offset_atIndex(Some(&lease.allocation.arguments), 0, 4);
            pass.setFragmentBuffer_offset_atIndex(Some(lease.outlines.records()), 0, 5);
            pass.setFragmentBuffer_offset_atIndex(Some(&lease.outlines.curve_table), 0, 6);
        }
    }

    pub(crate) fn finish(&self, pass: &ProtocolObject<dyn MTLRenderCommandEncoder>) {
        pass.updateFence_afterStages(&self.texture_fence, MTLRenderStages::Fragment);
    }
}

fn tracked_buffer(device: &Device, bytes: usize) -> Result<Buffer, MetalError> {
    let buffer = device
        .newBufferWithLength_options(bytes, MTLResourceOptions::StorageModeShared | MTLResourceOptions::HazardTrackingModeTracked)
        .ok_or("Could not allocate the Metal glyph atlas metadata")?;
    // No command references this allocation until all generation tags and slot counts are initialized.
    unsafe { buffer.contents().cast::<u8>().as_ptr().write_bytes(0, bytes) };
    Ok(buffer)
}

fn size(width: usize) -> MTLSize {
    MTLSize { width, height: 1, depth: 1 }
}
