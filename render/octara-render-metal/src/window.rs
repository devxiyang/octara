//! Scene residency, presentation encoding, and completed spatial feedback for one window.

mod frame;

use crate::{
    GpuContext, MetalError, SubmitBackend,
    cull::CullState,
    effects::Effects,
    extensions::WindowExtensions,
    glyphs::{GlyphWindow, GlyphWork},
    residency::Residency,
    scene::{PrefixLists, SceneUpload, write},
    submit::{SubmitStatus, metal4::Metal4Window},
    target::{self, Buffer, Texture},
};
use frame::PendingFrame;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use octara_render::{
    abi::*,
    extensions::{GpuBufferHandle, GpuComputeExtension, GpuProfilerHook},
    pages::GpuScene,
};
use std::{sync::Arc, time::Duration};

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
    /// CPU execution calls. The GPU determines the number of draws in each range.
    pub render_executions: u32,
    pub encode: Duration,
}

/// Independent persistent scene and command ownership for a single presentation stream.
pub struct WindowGpuState {
    context: Arc<GpuContext>,
    residency: Residency,
    scene: SceneUpload,
    cull: CullState,
    modern: Option<Metal4Window>,
    root: Buffer,
    readback: [SpatialSlot; 2],
    frame_index: u64,
    completed: Option<u64>,
    completed_expansion: Option<ExpansionKey>,
    completed_prefix: Option<Arc<PrefixLists>>,
    pending_prefix: Option<Arc<PrefixLists>>,
    pending_expansion: Option<ExpansionKey>,
    pending: Option<PendingFrame>,
    offscreen_target: Option<Texture>,
    depth: Option<Texture>,
    glyph_window: GlyphWindow,
    glyph_work: Option<GlyphWork>,
    effects: Effects,
    extensions: WindowExtensions,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ExpansionKey {
    revision: u64,
    logical_width: u32,
}

struct SpatialSlot {
    world: Buffer,
    feedback: Buffer,

    spatial_count: usize,
}

impl WindowGpuState {
    pub fn new(context: Arc<GpuContext>) -> Result<Self, MetalError> {
        let device = context.device();
        let mut residency = Residency::new(device, "Octara window scene residency")?;
        let scene = SceneUpload::new(&context, &mut residency)?;
        let cull = CullState::new(&context, &mut residency)?;
        let root = target::shared_buffer(device, size_of::<SceneRoot>())?;
        residency.add(ProtocolObject::from_ref(&*root));
        let mut spatial_slot = || -> Result<SpatialSlot, MetalError> {
            let world = target::shared_buffer(device, 0)?;
            let feedback = target::shared_buffer(device, size_of::<GpuFrameFeedback>())?;
            residency.add(ProtocolObject::from_ref(&*world));
            residency.add(ProtocolObject::from_ref(&*feedback));
            Ok(SpatialSlot { world, feedback, spatial_count: 0 })
        };
        let readback = [spatial_slot()?, spatial_slot()?];
        residency.commit();
        let glyph_window = context.legacy().glyphs.window();
        let modern = (context.submit_backend() == SubmitBackend::Metal4).then(|| Metal4Window::new(device)).transpose()?;
        Ok(Self {
            context,
            residency,
            scene,
            cull,
            modern,
            root,
            readback,
            frame_index: 0,
            completed: None,
            completed_expansion: None,
            completed_prefix: None,
            pending_prefix: None,
            pending_expansion: None,
            pending: None,
            offscreen_target: None,
            depth: None,
            glyph_window,
            glyph_work: None,
            effects: Effects::default(),
            extensions: WindowExtensions::default(),
        })
    }

    pub fn context(&self) -> &Arc<GpuContext> {
        &self.context
    }

    pub fn scene_revision(&self) -> u64 {
        self.scene.revision
    }

    /// Resolves a scene texture for use by an extension while the scene owns its residency.
    pub fn bindless_texture(&self, index: usize) -> Option<octara_render::extensions::BindlessTextureHandle> {
        self.scene.leases.bindless_texture(index)
    }

    /// Runs an extension at its selected phase on this window's command stream.
    pub fn add_compute_extension(&mut self, extension: Box<dyn GpuComputeExtension>) {
        self.extensions.add_compute(extension);
    }

    /// Attaches a profiler that receives completed hardware counter samples.
    pub fn set_gpu_profiler(&mut self, hook: Option<Box<dyn GpuProfilerHook>>) -> Result<(), MetalError> {
        if !self.ready_for_frame() {
            return Err("The Metal window has a pending frame".into());
        }
        self.extensions.set_profiler(&self.context, hook)
    }

    /// Allocates a shared, resident argument buffer for extension dispatches.
    pub fn create_gpu_buffer(&mut self, bytes: &[u8]) -> Result<GpuBufferHandle, MetalError> {
        if !self.ready_for_frame() {
            return Err("The Metal window has a pending frame".into());
        }
        self.extensions.create_buffer(&self.context, &mut self.residency, bytes)
    }

    /// Borrows the extension buffer after the last GPU command has retired.
    pub fn completed_gpu_buffer(&mut self, handle: GpuBufferHandle) -> Option<&[u8]> {
        if !self.ready_for_frame() {
            return None;
        }
        self.extensions.buffer_bytes(handle).ok()
    }

    /// Releases a buffer after the last GPU command has retired.
    pub fn release_gpu_buffer(&mut self, handle: GpuBufferHandle) -> Result<(), MetalError> {
        if !self.ready_for_frame() {
            return Err("The Metal window has a pending frame".into());
        }
        self.extensions.remove_buffer(&mut self.residency, handle)
    }

    /// Updates scene pages while preserving GPU allocations with sufficient capacity.
    pub fn update_scene(&mut self, scene: &GpuScene) -> Result<(), MetalError> {
        if !self.ready_for_frame() {
            return Err("The Metal window has a pending frame".into());
        }
        self.effects.update(&self.context, &mut self.residency, scene)?;
        self.extensions.update_scene(&self.context, &mut self.residency, scene)?;
        if self.scene.geometry_changed(scene) || self.scene.order_changed(scene) {
            let prim_count = scene.page_order().iter().map(|id| scene.page_descs()[id.index() as usize].primitive_count()).sum();
            self.cull.reserve(&self.context, &mut self.residency, scene.page_order().len(), prim_count, self.effects.checkpoint_count())?;
        }
        self.scene.update(&self.context, &mut self.residency, scene)?;
        if let Some(glyphs) = &self.scene.glyphs {
            if self.glyph_work.is_none() {
                self.glyph_work = Some(GlyphWork::new(self.context.device(), &mut self.residency)?);
            }
            self.glyph_work.as_mut().expect("Metal glyph work").outlines = glyphs.count();
        }
        Ok(())
    }

    /// Updates the shared glyph atlas lifetime for this window's visibility.
    pub fn set_glyph_window_active(&mut self, active: bool) {
        self.glyph_window.set_active(active);
    }

    /// Make unused transient effect allocations purgeable while the window is hidden.
    pub fn set_effect_visible(&mut self, visible: bool) {
        self.effects.set_visible(visible);
        self.ready_for_frame();
    }

    /// Make completed transient effect allocations purgeable under memory pressure.
    pub fn set_effect_memory_pressure(&mut self, pressure: bool) {
        self.effects.set_pressure(pressure);
        self.ready_for_frame();
    }

    /// Resident bytes of this window's Metal allocations, excluding device-shared resources.
    pub fn resident_bytes(&self) -> u64 {
        self.residency.allocated_bytes()
    }

    /// Bytes reserved for the window's optional large-backdrop heap.
    pub fn effect_heap_bytes(&self) -> usize {
        self.effects.heap_bytes()
    }

    /// The current Metal purge state of the large-backdrop heap, if allocated.
    pub fn effect_heap_state(&self) -> Option<MTLPurgeableState> {
        self.effects.heap_state()
    }

    /// Returns immediately, even when the previous command is still executing.
    pub fn ready_for_frame(&mut self) -> bool {
        if let Some(frame) = &self.pending {
            match frame.prepared.status() {
                SubmitStatus::Completed => {
                    self.completed = Some(self.frame_index);
                    self.completed_expansion = self.pending_expansion.take();
                    self.completed_prefix = self.pending_prefix.take();
                    self.extensions.complete_profile(self.frame_index, &self.residency, &self.context);
                }
                SubmitStatus::Failed => {
                    self.pending_expansion = None;
                    self.pending_prefix = None;
                }
                _ => return false,
            }
            self.pending = None;
        }
        self.effects.trim_retired(&mut self.residency);
        true
    }

    /// Discards a pending encoding whose owner has abandoned it before enqueueing.
    pub fn discard_unsubmitted(&mut self) {
        if self.pending.as_ref().is_some_and(|frame| frame.prepared.status() == SubmitStatus::Recorded) {
            self.pending = None;
            self.pending_expansion = None;
            self.pending_prefix = None;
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

    /// Returns the newest completed list offsets, including the terminal row offset.
    pub fn completed_prefix_offsets(&mut self, list: usize) -> Option<&[f32]> {
        self.ready_for_frame();
        self.completed_prefix.as_ref()?.completed_offsets(list)
    }

    fn prepare_root(
        &mut self,
        index: u64,
        viewport: [f32; 2],
        parameters: FrameParameters,
        work: crate::compute::ComputeCounts,
    ) -> Result<(), MetalError> {
        let slot = &mut self.readback[(index & 1) as usize];
        slot.spatial_count = self.scene.compute_counts.spatial_nodes as usize;
        let size = slot.spatial_count * size_of::<WorldSpatial>();
        if slot.world.length() < size {
            let buffer = target::shared_buffer(self.context.device(), size.next_power_of_two())?;
            self.residency.remove(ProtocolObject::from_ref(&*slot.world));
            self.residency.add(ProtocolObject::from_ref(&*buffer));
            self.residency.commit();
            slot.world = buffer;
        }
        let buffers = &self.scene.buffers;
        let root = SceneRoot {
            segment_table_ptr: buffers.segment_table.gpuAddress(),
            page_descs_ptr: buffers.page_descs.gpuAddress(),
            page_order_ptr: buffers.page_order.gpuAddress(),
            chunk_bounds_ptr: buffers.input.chunk_bounds.gpuAddress(),
            spatial_nodes_ptr: buffers.input.spatial_nodes.gpuAddress(),
            spatial_extras_ptr: buffers.input.spatial_extras.gpuAddress(),
            tracks_ptr: buffers.track_descriptors.gpuAddress(),
            track_velocities_ptr: buffers.track_velocities.gpuAddress(),
            anchors_ptr: buffers.input.anchors.gpuAddress(),
            scrollbars_ptr: buffers.input.scrollbars.gpuAddress(),
            paragraphs_ptr: buffers.input.paragraphs.gpuAddress(),
            word_spans_ptr: buffers.input.words.gpuAddress(),
            code_grids_ptr: buffers.input.code_grids.gpuAddress(),
            selections_ptr: buffers.input.selections.gpuAddress(),
            track_values_ptr: buffers.track_values.gpuAddress(),
            prefix_lists_ptr: self.scene.prefix_lists.as_ref().map_or(0, |lists| lists.gpu_address()),
            prefix_list_count: self.scene.compute_counts.prefix_lists,
            world_spatial_ptr: slot.world.gpuAddress(),
            frame_feedback_ptr: slot.feedback.gpuAddress(),
            visible_opaque_ptr: buffers.visible_opaque.gpuAddress(),
            visible_alpha_ptr: buffers.visible_alpha.gpuAddress(),
            bindless_textures_ptr: self.scene.texture_table.gpuAddress(),
            primitive_tables_ptr: buffers.primitives.table.gpuAddress(),
            curve_bands_ptr: buffers.curve_table.gpuAddress(),
            glyph_table_ptr: self.scene.glyphs.as_ref().map_or(0, |glyphs| glyphs.table.gpuAddress()),
            backdrop_parameters_ptr: self.effects.parameters_address(),
            frame_time_s: parameters.frame_time_s,
            frame_index: index,
            viewport_px: viewport,
            inv_viewport_px: viewport.map(|dimension| dimension.recip()),
            pointer_px: parameters.pointer_px,
            scale_factor: parameters.scale_factor,
            spatial_node_count: slot.spatial_count as u32,
            page_order_count: self.scene.page_count,
            flags: self.scene.flags | if self.extensions.profiler.is_some() { SCENE_PROFILER_ACTIVE } else { 0 },
            extension_parameters_ptr: self.extensions.parameters_address(),
            active_track_count: self.scene.compute_counts.tracks,
            anchor_count: self.scene.compute_counts.anchors,
            scrollbar_count: self.scene.compute_counts.scrollbars,
            dirty_paragraph_count: work.paragraphs,
            code_grid_count: self.scene.compute_counts.code_grids,
            selection_count: work.selections,
            max_spatial_depth: self.scene.compute_counts.max_spatial_depth,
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
