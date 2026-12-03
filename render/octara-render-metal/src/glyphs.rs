//! Shared device glyph outlines and GPU-rasterized coverage atlas.

mod outlines;
mod pressure;

pub(crate) use outlines::{GlyphBuffers, OutlineCache};
pub(crate) use pressure::{GlyphRead, GlyphWindow};

use std::sync::{Arc, Mutex};

use bytemuck::bytes_of;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::*;
use octara_core::model::memory::MemoryPressure;
use octara_render::abi::SceneRootPush;

use crate::{
    MetalError,
    extensions::{ProfileStage, Profiler},
    residency::Residency,
    submit::{ComputeEncoder, FrameEncoder, RenderEncoder, RenderProfile},
    target::{self, Buffer, Device, Library},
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
    device: Retained<Device>,
    atlas: Arc<AtlasLifetime>,
    allocate_fence: Retained<ProtocolObject<dyn MTLFence>>,
    texture_fence: Retained<ProtocolObject<dyn MTLFence>>,
    map: Buffer,
    slots: Buffer,
    state: Buffer,
    begin: Compute,
    requests: Compute,
    allocate: Compute,
    raster: Render,
    residency: Residency,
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
    pub(crate) fn new(device: &Device, library: &Library) -> Result<Self, MetalError> {
        let mut residency = Residency::new(device, "Octara glyph atlas residency")?;
        let allocate_fence = device.newFence().ok_or("Could not allocate the glyph allocate fence")?;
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

        Ok(Self {
            outlines: Mutex::new(OutlineCache::default()),
            device: library.device(),
            atlas: AtlasLifetime::new(),
            allocate_fence,
            texture_fence,
            map,
            slots,
            state,
            begin: compute("glyph_begin")?,
            requests: compute("glyph_requests")?,
            allocate: compute("glyph_allocate")?,
            raster,
            residency,
        })
    }

    /// Initialize the atlas fence on the queue that submits its render passes.
    pub(crate) fn initialize(&self, frame: &impl FrameEncoder) -> Result<(), MetalError> {
        let compute = frame.compute(None, ProfileStage::Prepare)?;
        compute.update_fence(&self.texture_fence);
        compute.finish();
        Ok(())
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
        frame: &impl FrameEncoder,
        root: &Buffer,
        work: &GlyphWork,
        culling: &ProtocolObject<dyn MTLFence>,
        profiler: Option<&Profiler>,
        outlines: &Arc<GlyphBuffers>,
    ) -> Result<GlyphRead, MetalError> {
        let slices = work.outlines.saturating_mul(10).div_ceil(ATLAS_SLOTS_PER_SLICE * 9).clamp(1, ATLAS_SLICES);
        let lease = self.atlas.acquire(&self.device, slices, outlines)?;
        frame.use_residency(self.residency.set());
        frame.use_residency(lease.residency());
        let push = SceneRootPush { scene_root_ptr: root.gpuAddress() };
        let compute = frame.compute(profiler, ProfileStage::Prepare)?;
        compute.wait_fence(culling);
        compute.set_pipeline(&self.begin);
        compute.set_bytes(0, bytes_of(&push));
        compute.set_buffer(1, &work.commands, 0);
        compute.set_buffer(2, &self.state, 0);
        compute.set_bytes(3, bytes_of(&[lease.generation, lease.slot_count()]));
        compute.dispatch_groups(size(1), size(1));

        compute.barrier(MTLBarrierScope::Buffers);
        compute.set_pipeline(&self.requests);
        compute.set_buffer(2, &self.map, 0);
        compute.set_buffer(3, &self.slots, 0);
        compute.set_buffer(4, &work.jobs, 0);
        compute.dispatch_indirect(&work.commands, 0, size(GLYPH_THREADS));
        compute.barrier(MTLBarrierScope::Buffers);
        compute.set_pipeline(&self.allocate);
        compute.set_buffer(5, &self.state, 0);
        compute.dispatch_groups(size(1), size(GLYPH_THREADS));
        // Signal a dedicated fence after glyph_allocate. Reusing `culling` here lets Metal 4's
        // merged compute encoder satisfy the render pass wait with `cull_compute`'s earlier signal.
        compute.update_fence(&self.allocate_fence);
        compute.finish();

        let pass = MTLRenderPassDescriptor::renderPassDescriptor();
        pass.setRenderTargetArrayLength(lease.allocation.slices);
        let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        color.setTexture(Some(&lease.allocation.texture));
        color.setLoadAction(MTLLoadAction::Load);
        color.setStoreAction(MTLStoreAction::Store);
        let raster = frame.render(&pass, profiler, RenderProfile::Glyphs)?;
        raster.wait_fence(&self.allocate_fence, MTLRenderStages::Vertex | MTLRenderStages::Fragment);
        raster.wait_fence(&self.texture_fence, MTLRenderStages::Fragment);
        raster.set_pipeline(&self.raster);
        raster.set_vertex_bytes(0, bytes_of(&push));
        raster.set_vertex_buffer(1, &work.jobs, 0);
        raster.draw_indirect(&work.commands, DRAW_OFFSET);
        raster.update_fence(&self.texture_fence, MTLRenderStages::Fragment);
        raster.finish();
        Ok(lease)
    }

    pub(crate) fn bind(&self, pass: &impl RenderEncoder, lease: &GlyphRead) {
        // The vertex stage reads `self.map` (written by glyph_allocate) and the fragment stage
        // samples the atlas texture (written by glyph_raster). Waiting on `texture_fence` for
        // both stages orders both reads after glyph_allocate and glyph_raster.
        pass.wait_fence(&self.texture_fence, MTLRenderStages::Vertex | MTLRenderStages::Fragment);
        pass.set_vertex_buffer(2, &self.map, 0);
        pass.set_vertex_bytes(3, bytes_of(&lease.generation));
        pass.set_fragment_buffer(4, &lease.allocation.arguments, 0);
        pass.set_fragment_buffer(5, lease.outlines.records(), 0);
        pass.set_fragment_buffer(6, &lease.outlines.curve_table, 0);
    }

    pub(crate) fn finish(&self, pass: &impl RenderEncoder) {
        pass.update_fence(&self.texture_fence, MTLRenderStages::Fragment);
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
