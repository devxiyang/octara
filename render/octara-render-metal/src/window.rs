//! Scene residency, presentation encoding, and completed spatial feedback for one window.

use crate::{
    GpuContext, MetalError, external,
    residency::Residency,
    scene::{SceneUpload, write},
    target::{self, Buffer, Command, Texture},
};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use octara_render::{abi::*, pages::GpuScene};
use std::{
    ptr::{self, NonNull},
    sync::Arc,
    time::{Duration, Instant},
};

/// Display-time scalar data for the current render target.
#[derive(Clone, Copy, Debug)]
pub struct FrameParameters {
    pub scale_factor: f32,
    pub frame_time_s: f64,
    pub pointer_px: [f32; 2],
    pub clear_color: [f64; 4],
}

impl Default for FrameParameters {
    fn default() -> Self {
        Self { scale_factor: 1.0, frame_time_s: 0.0, pointer_px: [0.0; 2], clear_color: [0.0; 4] }
    }
}

/// The recorded frame index and submission work.
#[derive(Clone, Copy, Debug)]
pub struct FrameStats {
    pub frame_index: u64,
    pub draw_calls: u32,
    pub opaque_instances: u32,
    pub alpha_instances: u32,
    pub encode: Duration,
}

/// Independent persistent scene and command ownership for a single presentation stream.
pub struct WindowGpuState {
    context: Arc<GpuContext>,
    residency: Residency,
    scene: SceneUpload,
    root: Buffer,
    readback: [SpatialSlot; 2],
    frame_index: u64,
    completed: Option<u64>,
    pending: Option<Retained<Command>>,
    depth: Option<Texture>,
    _heap: Retained<ProtocolObject<dyn MTLHeap>>,
}

struct SpatialSlot {
    world: Buffer,
    feedback: Buffer,
    scene_revision: Option<u64>,
    spatial_count: usize,
}

impl WindowGpuState {
    pub fn new(context: Arc<GpuContext>) -> Result<Self, MetalError> {
        let device = context.device();
        let mut residency = Residency::new(device, None, "Octara window scene residency")?;
        let scene = SceneUpload::new(&context, &mut residency)?;
        let root = target::shared_buffer(device, size_of::<SceneRoot>())?;
        residency.add(ProtocolObject::from_ref(&*root));
        let mut spatial_slot = || -> Result<SpatialSlot, MetalError> {
            let world = target::shared_buffer(device, 0)?;
            let feedback = target::shared_buffer(device, size_of::<GpuFrameFeedback>())?;
            residency.add(ProtocolObject::from_ref(&*world));
            residency.add(ProtocolObject::from_ref(&*feedback));
            Ok(SpatialSlot { world, feedback, scene_revision: None, spatial_count: 0 })
        };
        let readback = [spatial_slot()?, spatial_slot()?];
        let heap_desc = MTLHeapDescriptor::new();
        heap_desc.setStorageMode(MTLStorageMode::Private);
        heap_desc.setSize(SEGMENT_BYTES);
        let heap = device.newHeapWithDescriptor(&heap_desc).ok_or("Could not create the window's Metal transient heap")?;
        residency.add(ProtocolObject::from_ref(&*heap));
        residency.commit();
        Ok(Self { context, residency, scene, root, readback, frame_index: 0, completed: None, pending: None, depth: None, _heap: heap })
    }

    pub fn context(&self) -> &Arc<GpuContext> {
        &self.context
    }

    pub fn scene_revision(&self) -> u64 {
        self.scene.revision
    }

    /// Updates scene pages while preserving GPU allocations with sufficient capacity.
    pub fn update_scene(&mut self, scene: &GpuScene) -> Result<(), MetalError> {
        if !self.ready_for_frame() {
            return Err("The Metal window has a pending frame".into());
        }
        self.scene.update(&self.context, &mut self.residency, scene)
    }

    /// Returns immediately, even when the previous command is still executing.
    pub fn ready_for_frame(&mut self) -> bool {
        if let Some(command) = &self.pending {
            match command.status() {
                MTLCommandBufferStatus::Completed => self.completed = Some(self.frame_index),
                MTLCommandBufferStatus::Error => {}
                _ => return false,
            }
            self.pending = None;
        }
        true
    }

    /// Discards a pending encoding whose owner has abandoned it before enqueueing.
    pub fn discard_unsubmitted(&mut self) {
        if self.pending.as_ref().is_some_and(|command| command.status() == MTLCommandBufferStatus::NotEnqueued) {
            self.pending = None;
        }
    }

    /// Returns the newest completed spatial data without waiting on a GPU fence.
    pub fn completed_spatial(&mut self) -> Option<(u64, &[WorldSpatial], GpuFrameFeedback)> {
        self.ready_for_frame();
        let index = self.completed?;
        let slot = &self.readback[(index & 1) as usize];
        // The completed command and current in-flight command use different slots.
        // The returned borrow also prevents another encoding from repurposing it.
        let spatial = unsafe { std::slice::from_raw_parts(slot.world.contents().cast::<WorldSpatial>().as_ptr(), slot.spatial_count) };
        let feedback = unsafe { slot.feedback.contents().cast::<GpuFrameFeedback>().as_ptr().read() };
        Some((index, spatial, feedback))
    }

    /// Records one display pass into an open command buffer from this context's queue.
    ///
    /// The caller is responsible for recording presentation and committing or
    /// discarding the command before recording the next frame on this window.
    pub fn encode(
        &mut self,
        command: &Command,
        target: &ProtocolObject<dyn MTLTexture>,
        parameters: FrameParameters,
    ) -> Result<FrameStats, MetalError> {
        let start = Instant::now();
        if !self.ready_for_frame() {
            return Err("The Metal window has a pending frame".into());
        }
        if !parameters.scale_factor.is_finite() || parameters.scale_factor <= 0.0 || !parameters.frame_time_s.is_finite() {
            return Err("Metal frame scale and time must be finite, with a positive scale".into());
        }
        if command.status() != MTLCommandBufferStatus::NotEnqueued || !command.retainedReferences() {
            return Err("Metal render encoding requires an open command buffer with retained references".into());
        }
        if !ptr::eq(&*command.commandQueue(), self.context.queue()) || !ptr::eq(&*target.device(), self.context.device()) {
            return Err("Metal frame command and target must belong to the window's device and queue".into());
        }
        let [width, height] = [target.width(), target.height()];
        self.prepare_depth(width, height)?;
        let mut frame_index = self.frame_index.checked_add(1).ok_or("Metal frame index exhausted")?;
        if self.completed.is_some_and(|frame| (frame ^ frame_index) & 1 == 0) {
            // An abandoned or failed submission cannot replace a readable slot.
            frame_index = frame_index.checked_add(1).ok_or("Metal frame index exhausted")?;
        }
        self.prepare_root(frame_index, [width as f32, height as f32], parameters)?;
        let pipeline = self.context.pipelines(target.pixelFormat())?;
        self.residency.attach(command);
        let external = external::Frame::begin(command, &self.scene.external)?;
        let pass = target::begin_pass(command, target, self.depth.as_deref().expect("depth attachment"), parameters.clear_color)?;
        let push = SceneRootPush { scene_root_ptr: self.root.gpuAddress() };
        unsafe {
            pass.setVertexBytes_length_atIndex(NonNull::from_ref(&push).cast(), size_of::<SceneRootPush>(), 0);
            pass.setFragmentBytes_length_atIndex(NonNull::from_ref(&push).cast(), size_of::<SceneRootPush>(), 0);
        }
        let draw = self.scene.draw;
        let mut draw_calls = 0;
        pass.setDepthStencilState(Some(&self.context.opaque_depth));
        if draw.solid > 0 {
            pass.setRenderPipelineState(&pipeline.opaque);
            draw_instances(&pass, draw.solid, 0);
            draw_calls += 1;
        }
        if draw.cutout > 0 {
            pass.setRenderPipelineState(&pipeline.cutout);
            draw_instances(&pass, draw.cutout, draw.solid);
            draw_calls += 1;
        }
        if draw.alpha > 0 {
            pass.setDepthStencilState(Some(&self.context.alpha_depth));
            pass.setRenderPipelineState(&pipeline.alpha);
            draw_instances(&pass, draw.alpha, 0);
            draw_calls += 1;
        }
        pass.endEncoding();
        external.finish(command);

        // The command may outlive a closed window. Metal retains directly
        // referenced attachments, but the scene root also contains GPU addresses.
        pin_scene(command, &self.context, &self.scene, &self.root, &self.readback[(frame_index & 1) as usize]);
        self.pending = Some(unsafe { Retained::retain(ptr::from_ref(command).cast_mut()) }.expect("live Metal command buffer"));
        self.frame_index = frame_index;
        Ok(FrameStats {
            frame_index,
            draw_calls,
            opaque_instances: draw.solid + draw.cutout,
            alpha_instances: draw.alpha,
            encode: start.elapsed(),
        })
    }

    fn prepare_root(&mut self, index: u64, viewport: [f32; 2], parameters: FrameParameters) -> Result<(), MetalError> {
        let slot = &mut self.readback[(index & 1) as usize];
        if slot.scene_revision != Some(self.scene.revision) {
            let size = size_of_val(self.scene.world.as_slice());
            if slot.world.length() < size {
                let buffer = target::shared_buffer(self.context.device(), size.next_power_of_two())?;
                self.residency.remove(ProtocolObject::from_ref(&*slot.world));
                self.residency.add(ProtocolObject::from_ref(&*buffer));
                self.residency.commit();
                slot.world = buffer;
            }
            write(&slot.world, 0, &self.scene.world);
            slot.spatial_count = self.scene.world.len();
            slot.scene_revision = Some(self.scene.revision);
        }
        let feedback = GpuFrameFeedback {
            visible_opaque_count: self.scene.draw.solid + self.scene.draw.cutout,
            visible_alpha_count: self.scene.draw.alpha,
            ..GpuFrameFeedback::default()
        };
        write(&slot.feedback, 0, &[feedback]);
        let buffers = &self.scene.buffers;
        let root = SceneRoot {
            segment_table_ptr: buffers.segment_table.gpuAddress(),
            page_descs_ptr: buffers.page_descs.gpuAddress(),
            page_order_ptr: buffers.page_order.gpuAddress(),
            chunk_bounds_ptr: buffers.chunk_bounds.gpuAddress(),
            spatial_nodes_ptr: buffers.spatial_nodes.gpuAddress(),
            world_spatial_ptr: slot.world.gpuAddress(),
            frame_feedback_ptr: slot.feedback.gpuAddress(),
            visible_opaque_ptr: buffers.visible_opaque.gpuAddress(),
            visible_alpha_ptr: buffers.visible_alpha.gpuAddress(),
            bindless_textures_ptr: self.scene.texture_table,
            curve_bands_ptr: buffers.curve_table.gpuAddress(),
            frame_time_s: parameters.frame_time_s,
            frame_index: index,
            viewport_px: viewport,
            inv_viewport_px: viewport.map(|dimension| dimension.recip()),
            pointer_px: parameters.pointer_px,
            scale_factor: parameters.scale_factor,
            spatial_node_count: slot.spatial_count as u32,
            page_order_count: self.scene.page_count,
            flags: self.scene.flags,
            focused_spatial_id: NO_SPATIAL_NODE,
            prev_focused_spatial_id: NO_SPATIAL_NODE,
            hovered_spatial_id: NO_SPATIAL_NODE,
            ..SceneRoot::default()
        };
        write(&self.root, 0, &[root]);
        Ok(())
    }

    fn prepare_depth(&mut self, width: usize, height: usize) -> Result<(), MetalError> {
        if self.depth.as_ref().is_none_or(|depth| depth.width() != width || depth.height() != height) {
            self.depth = Some(target::texture(
                self.context.device(),
                MTLPixelFormat::Depth16Unorm,
                width,
                height,
                MTLStorageMode::Memoryless,
                MTLTextureUsage::RenderTarget,
            )?);
        }
        Ok(())
    }
}

fn draw_instances(pass: &ProtocolObject<dyn MTLRenderCommandEncoder>, count: u32, start: u32) {
    unsafe {
        pass.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
            MTLPrimitiveType::TriangleStrip,
            0,
            4,
            count as usize,
            start as usize,
        );
    }
}

fn pin_scene(command: &Command, context: &Arc<GpuContext>, scene: &SceneUpload, root: &Buffer, slot: &SpatialSlot) {
    let owners = (context.clone(), scene.buffers.clone(), scene.leases.clone(), root.clone(), slot.world.clone(), slot.feedback.clone());
    let completed = block2::RcBlock::new(move |_: NonNull<Command>| {
        // Capturing the whole set retains it until Metal retires the copied handler.
        std::hint::black_box(&owners);
    });
    // The retained Metal buffer owners do not mutate their data when dropped.
    unsafe { command.addCompletedHandler(block2::RcBlock::as_ptr(&completed)) };
}
