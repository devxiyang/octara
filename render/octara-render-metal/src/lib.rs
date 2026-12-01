//! Apple Metal encoding for Octara frame scenes.

#![cfg(any(target_os = "macos", target_os = "ios"))]

mod atlas;
mod backdrop;
mod custom_pass;
mod encode;
mod external;
mod pipeline;
mod prepare;
mod readers;
mod recording;
mod residency;
mod ring;
mod shader_backdrop;
mod shader_source;
mod target;
mod transition;

pub use custom_pass::{MetalPass, MetalPassEncoder};
pub use external::{
    MetalTextureCache, MetalTextureFence, external_texture_from_iosurface, external_texture_from_iosurface_with_fence,
    external_texture_from_metal, external_texture_from_metal_with_fence, publish_metal_texture_frame,
};
pub use transition::MetalPresentation;

use encode::{LayerTargets, Render};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use octara_model::{
    capture::{PaintReceipt, PaintSample},
    geometry::Size,
    memory::{CacheTrim, MemoryPressure},
    paint::{ChunkRef, FrameScene},
};
use octara_render::RenderOptFlags;
use octara_render::plan::Raster;
use octara_render::plan::{
    ChunkPlanCache, CompositorTable, CompositorWrite, DrawScheduler, FrameProfile, GlyphCache, OutputColor, PlannerScratch, SceneSnapshot,
    TargetInfo,
};
use pipeline::{Pipeline, Pipelines};
use prepare::{ChunkPool, PrepareScratch, PreparedFrame};
use residency::{Queue, Residency};
use ring::FrameRing;
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
    time::Instant,
};
use target::{Attachments, Command, Device, Output, Surface};

/// Measurements and author-paint outcomes for the commands recorded into a frame.
pub struct MetalEncodedFrame {
    pub profile: FrameProfile,
    pub receipts: Vec<PaintReceipt>,
    pub presentation: MetalPresentation,
}

/// Stable identity of one drawable stream. Clones keep that stream's state alive.
#[derive(Clone, Default)]
pub struct MetalSurfaceId(Arc<()>);

impl MetalSurfaceId {
    fn key(&self) -> usize {
        Arc::as_ptr(&self.0).addr()
    }
}

/// The destination for a window frame.
pub struct MetalSurfaceTarget<'a> {
    pub id: &'a MetalSurfaceId,
    pub texture: &'a ProtocolObject<dyn MTLTexture>,
    pub color: OutputColor,
}

/// A Metal renderer for one device worker. The caller supplies the target and command
/// buffer and controls submission and presentation.
pub struct MetalRenderer {
    resources: MetalDeviceResources,
    windows: HashMap<usize, (Weak<()>, MetalWindowState)>,
    offscreen: MetalWindowState,
}

struct MetalDeviceResources {
    device: Retained<Device>,
    optimizations: RenderOptFlags,
    pipelines: Pipelines,
    glyphs: GlyphCache,
    chunks: ChunkPlanCache,
    planner: PlannerScratch,
    preparation: PrepareScratch,
    transition_plan: Vec<Option<transition::TransitionPlan>>,
    spatial_writes: Vec<CompositorWrite>,
    draw_scheduler: DrawScheduler,
    chunk_pool: ChunkPool,
    atlases: atlas::Atlases,
    residency: Option<Residency>,
    backdrop_options: backdrop::Options,
}

#[derive(Default)]
struct MetalWindowState {
    attachments: Attachments,
    layer_targets: LayerTargets,
    surface: Option<Surface>,
    retained: Option<RetainedPlan>,
    queue: Option<Retained<Queue>>,
    previous: Vec<Retained<Command>>,
    transitions: transition::History,
    custom_passes: custom_pass::Cache,
    ring: FrameRing,
    defer_backdrop_work: bool,
}

struct RetainedPlan {
    format: MTLPixelFormat,
    extent: [u32; 2],
    size: Size,
    scale: f32,
    manifest: Weak<[ChunkRef]>,
    encoding: FrameEncoding,
    output_resolve: bool,
    output_copyable: bool,
}

struct FrameEncoding {
    frame: PreparedFrame,
    table: Option<CompositorTable>,
    geometry_slot: usize,
    spatial: SpatialPlacement,
}

#[derive(Clone, Copy)]
struct SpatialPlacement {
    slot: usize,
    offset: usize,
}

impl MetalRenderer {
    /// Compiles the built-in Metal shaders and creates the device's common states.
    pub fn new(device: Retained<Device>) -> Result<Self, String> {
        Self::with_optimizations(device, RenderOptFlags::ALL)
    }

    /// Compiles the Metal renderer with a selected set of render optimizations.
    pub fn with_optimizations(device: Retained<Device>, optimizations: RenderOptFlags) -> Result<Self, String> {
        #[cfg(not(target_abi = "sim"))]
        if !device.supportsFamily(MTLGPUFamily::Apple7) {
            return Err("Octara Metal requires an Apple7 or newer GPU".into());
        }
        let pipelines = Pipelines::new(&device, optimizations)?;
        Ok(Self {
            resources: MetalDeviceResources {
                device,
                optimizations,
                draw_scheduler: DrawScheduler::with_optimizations(pipelines.hollow.enabled(), optimizations),
                pipelines,
                glyphs: GlyphCache::with_optimizations(optimizations),
                chunks: ChunkPlanCache::default(),
                planner: PlannerScratch::default(),
                preparation: PrepareScratch::default(),
                transition_plan: Vec::new(),
                spatial_writes: Vec::new(),
                chunk_pool: ChunkPool::default(),
                atlases: atlas::Atlases::default(),
                residency: None,
                backdrop_options: backdrop::Options::default(),
            },
            windows: HashMap::new(),
            offscreen: MetalWindowState::default(),
        })
    }

    pub fn set_backpressure(&mut self, pressure: octara_model::frame_pacing::FrameBackpressure) {
        self.resources.backdrop_options.defer_work =
            self.resources.optimizations.contains(RenderOptFlags::ADAPTIVE_PACING) && pressure.defer_background();
    }

    /// Releases rebuildable caches between command recordings.
    pub fn trim_memory(&mut self, pressure: MemoryPressure) {
        let mut trim = CacheTrim::new(pressure, true);
        self.resources.chunks.trim_memory(&mut trim);
        self.resources.atlases.trim_memory(&mut trim);
        if pressure == MemoryPressure::Critical {
            self.windows.retain(|_, (owner, _)| owner.strong_count() != 0);
            for (_, window) in self.windows.values_mut() {
                window.attachments.trim_effect_scratch();
            }
            self.offscreen.attachments.trim_effect_scratch();
        }
        self.resources.chunk_pool.trim_memory(&mut trim);
        self.update_residency(true, None);
    }

    /// Publishes the submitted frame's transition and backdrop pixels after host acceptance.
    pub fn accept_presentation(&mut self, presentation: MetalPresentation) {
        if let Some(key) = presentation.surface {
            if let Some((owner, window)) = self.windows.get_mut(&key)
                && owner.strong_count() != 0
            {
                window.transitions.accept(presentation);
            }
        } else {
            self.offscreen.transitions.accept(presentation);
        }
    }

    /// Records one frame scene using an open command buffer with retained references.
    ///
    /// Commit a successful recording before encoding another frame on the same queue to
    /// reuse its backing pixels and prepared resources. Discard the command buffer on error.
    /// An unsubmitted successful recording can pin external texture owners until the next
    /// recording or the renderer's destruction.
    /// The texture must belong to the renderer's device and support render targets. A
    /// drawable with framebuffer-only access uses a render transfer when needed.
    /// Unsupported author programs draw their ordinary fallback and report the outcome.
    pub fn encode(
        &mut self,
        command: &ProtocolObject<dyn MTLCommandBuffer>,
        drawable: &ProtocolObject<dyn MTLTexture>,
        list: &FrameScene,
        scale: f32,
        color: OutputColor,
        sample: Option<PaintSample>,
    ) -> Result<MetalEncodedFrame, String> {
        self.encode_target(command, None, drawable, list, scale, color, sample, true)
    }

    /// Record a frame with backing pixels and paint history local to its surface.
    pub fn encode_surface(
        &mut self,
        command: &Command,
        target: MetalSurfaceTarget<'_>,
        list: &FrameScene,
        scale: f32,
        sample: Option<PaintSample>,
    ) -> Result<MetalEncodedFrame, String> {
        self.encode_target(command, Some(target.id), target.texture, list, scale, target.color, sample, true)
    }

    /// Records a native window whose host consumes frame progress without paint receipts.
    pub fn encode_window(
        &mut self,
        command: &Command,
        target: MetalSurfaceTarget<'_>,
        list: &FrameScene,
        scale: f32,
        sample: PaintSample,
    ) -> Result<MetalEncodedFrame, String> {
        self.encode_target(command, Some(target.id), target.texture, list, scale, target.color, Some(sample), false)
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_target(
        &mut self,
        command: &Command,
        id: Option<&MetalSurfaceId>,
        drawable: &ProtocolObject<dyn MTLTexture>,
        list: &FrameScene,
        scale: f32,
        color: OutputColor,
        sample: Option<PaintSample>,
        collect_receipts: bool,
    ) -> Result<MetalEncodedFrame, String> {
        if !scale.is_finite() || scale <= 0.0 {
            return Err("Octara Metal requires a finite positive scale".into());
        }
        if !std::ptr::eq(&*command.device(), &*self.resources.device) || !std::ptr::eq(&*drawable.device(), &*self.resources.device) {
            return Err("Octara Metal command buffer and target must use the renderer's device".into());
        }
        if !command.retainedReferences() || command.status().0 > MTLCommandBufferStatus::Enqueued.0 {
            return Err("Octara Metal requires an open command buffer with retained references".into());
        }
        let output = Output::new(drawable, color)?;
        let windows_before = self.windows.len();
        self.windows.retain(|_, (owner, _)| owner.strong_count() != 0);
        let retired_windows = self.windows.len() != windows_before;
        let resources = &mut self.resources;
        let queue = command.commandQueue();
        let new_residency = resources.residency.as_ref().is_none_or(|residency| !residency.matches_queue(&queue));
        if new_residency {
            resources.atlases.clear();
            resources.residency = Some(Residency::new(&resources.device, queue.clone()));
        }
        resources.atlases.retire_invalid_writes(command);

        let window = if let Some(id) = id {
            &mut self.windows.entry(id.key()).or_insert_with(|| (Arc::downgrade(&id.0), MetalWindowState::default())).1
        } else {
            &mut self.offscreen
        };
        let window_reset = window.check_previous(&queue);
        let previous_buffer = window.ring.buffer().map(|buffer| Retained::as_ptr(buffer).addr());
        // The borrowed Objective-C command is live and retainable for the current call.
        let command = unsafe { Retained::retain(std::ptr::from_ref(command).cast_mut()) }.expect("live Metal command buffer");
        let mut result = match window.record(resources, &command, drawable, list, scale, output, sample, collect_receipts) {
            Ok(mut frame) => {
                window.previous.push(command.clone());
                frame.presentation.surface = id.map(MetalSurfaceId::key);
                Ok(frame)
            }
            Err(error) => {
                window.retained = None;
                window.attachments.invalidate_layer_content();
                if let Some(surface) = &mut window.surface {
                    surface.snapshot = None;
                }
                Err(error)
            }
        };
        let rebuilt_buffer = previous_buffer != window.ring.buffer().map(|buffer| Retained::as_ptr(buffer).addr());
        // Consume each resource owner's change flag before refreshing residency.
        let dirty = new_residency
            | window_reset
            | rebuilt_buffer
            | window.take_allocations_changed()
            | resources.atlases.take_allocations_changed()
            | resources.chunk_pool.take_allocations_changed()
            | retired_windows;
        let elapsed = self.update_residency(dirty, result.is_ok().then_some(&*command));
        if let Ok(frame) = &mut result {
            frame.profile.prepare += elapsed;
        }
        result
    }
}

impl MetalWindowState {
    fn check_previous(&mut self, queue: &Retained<Queue>) -> bool {
        if self.queue.as_ref().is_none_or(|previous| !std::ptr::eq(&**previous, &**queue)) {
            *self = Self { queue: Some(queue.clone()), ..Self::default() };
            return true;
        }
        // Submitted writes complete in queue order. Track each pending recording
        // so an older failed write also invalidates snapshots based on its pixels.
        let mut invalid = false;
        self.previous.retain(|command| match command.status() {
            MTLCommandBufferStatus::Committed | MTLCommandBufferStatus::Scheduled => true,
            MTLCommandBufferStatus::Completed => false,
            _ => {
                invalid = true;
                false
            }
        });
        if invalid {
            self.retained = None;
            self.attachments.invalidate_layer_content();
            if let Some(surface) = &mut self.surface {
                surface.snapshot = None;
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn record(
        &mut self,
        resources: &mut MetalDeviceResources,
        command: &Retained<Command>,
        drawable: &ProtocolObject<dyn MTLTexture>,
        list: &FrameScene,
        scale: f32,
        output: Output,
        sample: Option<PaintSample>,
        collect_receipts: bool,
    ) -> Result<MetalEncodedFrame, String> {
        let started = Instant::now();
        self.transitions.prune();
        self.custom_passes.prune();
        let mut profile = FrameProfile { damage_area_ratio: 1.0, ..FrameProfile::default() };
        let target = TargetInfo {
            extent: output.extent,
            scale,
            max_texture_dimension: 16384,
            copyable: output.blit,
            encode_output: output.requires_resolve(),
        };
        let mut encoding = self.prepare(resources, command, list, target, output.working_format(), sample, &mut profile)?;
        let FrameEncoding { frame, table, geometry_slot, spatial } = &mut encoding;
        let retain = sample.is_some() && resources.optimizations.contains(RenderOptFlags::PARTIAL_DAMAGE);
        if self.surface.as_ref().is_none_or(|surface| !surface.matches(output, frame.resolve_output, retain)) {
            self.surface = Some(Surface::new(&resources.device, output, frame.resolve_output, retain)?);
        }
        let surface = self.surface.as_mut().expect("the surface has an attachment");
        let is_spatial = table.is_some();
        let expected_revisions = frame.external.iter().flatten().map(|handle| handle.frame_revision()).collect::<Vec<_>>();
        let (mut next_snapshot, raster) = if surface.tracks_damage() && !frame.active_transition {
            let previous = surface.snapshot.take();
            let snapshot = SceneSnapshot::new(list, scale, output.extent, &mut resources.glyphs, is_spatial, true, previous.as_ref());
            let damage = previous
                .as_ref()
                .and_then(|previous| snapshot.damage_since_with_refreshed_paints(previous, &frame.custom_passes.refreshed_retained));
            (snapshot.can_retain().then_some(snapshot), Raster::for_damage(damage, output.extent))
        } else {
            (None, Raster::Full)
        };
        let (mut backed, mut raster) = surface.prepare_backing(&resources.device, raster, frame.reads_root())?;
        let external_frame = if !matches!(raster, Raster::Reuse) && !expected_revisions.is_empty() {
            let acquired = external::Frame::begin(command, frame.external.iter().flatten())?;
            if !acquired.matches_revisions(&expected_revisions) {
                // A producer published while the damage snapshot was being built. Raster the
                // complete acquired generation and derive a fresh snapshot on the next frame.
                (backed, raster) = surface.prepare_backing(&resources.device, Raster::Full, frame.reads_root())?;
                next_snapshot = None;
            }
            Some(acquired)
        } else {
            None
        };
        raster.profile(&mut profile, output.extent);
        let root = surface.draw_texture(drawable, backed);
        profile.root_color_bytes_per_pixel = if root.pixelFormat() == target::WORKING_FORMAT { 8 } else { 4 };
        let spatial_slots = table.as_ref().map_or(&[][..], CompositorTable::slots);
        if matches!(raster, Raster::Full) {
            self.defer_backdrop_work = resources.backdrop_options.defer_work;
        }
        let options = backdrop::Options {
            defer_work: self.defer_backdrop_work,
            reference: resources.backdrop_options.reference || !resources.optimizations.contains(RenderOptFlags::SHADER_PASS_FUSION),
            uncached: !resources.optimizations.contains(RenderOptFlags::LAYER_AND_BACKDROP_CACHE),
        };
        self.layer_targets.release_bindings();
        self.layer_targets.backdrops.rebuild(frame, &raster, spatial_slots, options);
        let transfer = surface.transfer_plan(backed, &raster);
        let mut graph = std::mem::take(&mut self.attachments.graph);
        let schedule = graph.compile(frame, &self.layer_targets.backdrops, &raster, transfer, resources.optimizations);
        let transfer = schedule.transfer;
        let layers = if matches!(raster, Raster::Reuse) {
            None
        } else {
            self.layer_targets.prepare(
                &resources.device,
                &mut self.attachments,
                frame,
                root,
                &mut resources.pipelines,
                &raster,
                schedule,
            )?;
            Some(&self.layer_targets)
        };
        if transfer.resolve {
            resources.pipelines.get(&resources.device, Pipeline::Resolve, output.format, MTLPixelFormat::Invalid)?;
        }
        profile.prepare = started.elapsed();
        let encoded_at = Instant::now();
        if let Some(layers) = &layers {
            if frame.has_resident_chunks() {
                resources.chunk_pool.record_read(command);
            }
            let render = Render {
                frame,
                pipelines: &resources.pipelines,
                targets: layers,
                atlases: &resources.atlases,
                buffer: self.ring.buffer().expect("prepared Metal upload arena"),
                chunk_pool: &resources.chunk_pool,
                spatial: spatial.offset,
                offsets: table.as_ref().map_or(&[], CompositorTable::slots),
                scale,
            };
            render.encode(command, root, target::premultiplied(list.background), &raster, &schedule.paint_order, &mut profile)?;
        }
        self.attachments.graph = graph;
        surface.transfer(command, drawable, &resources.pipelines, &raster, backed, transfer, &mut profile)?;
        if layers.is_some() {
            self.ring.record_read(command, *geometry_slot, spatial.slot);
        }
        if let Some(external_frame) = external_frame {
            external_frame.finish(command);
        }
        self.custom_passes.finish(&mut frame.custom_passes, command, sample);
        frame.external.clear();
        surface.did_record(backed, next_snapshot);
        profile.encode = encoded_at.elapsed();
        profile.atlas_bytes = frame.atlas_bytes;
        profile.active_instances = frame.active_instances;
        if layers.is_some() {
            [profile.shadow_candidate_pixels, profile.shadow_culled_pixels] = frame.shadow_coverage;
        }
        if profile.retained_prepare {
            profile.scheduled_chunks_reused = frame.resident_chunks().count();
        } else {
            profile.scheduled_chunks_reused = frame.scheduled_chunks_reused;
            profile.scheduled_chunks_built = frame.scheduled_chunks_built;
        }
        profile.atlas_resident_bytes = resources.atlases.resident_bytes();
        let changes = sample.zip(layers.as_ref()).map_or_else(Default::default, |(_, layers)| layers.transition_changes(frame, scale));
        let backdrops = layers.as_ref().map_or_else(Default::default, |layers| layers.backdrop_changes(frame, scale));
        self.layer_targets.release_bindings();
        let presentation = self.transitions.pending(command, changes, backdrops, sample);
        let receipts = if !collect_receipts {
            Vec::new()
        } else if table.is_some() || frame.has_resident_chunks() {
            frame.receipts.clone()
        } else {
            std::mem::take(&mut frame.receipts)
        };
        self.retained = Some(RetainedPlan {
            format: output.working_format(),
            extent: output.extent,
            size: list.size,
            scale,
            manifest: Arc::downgrade(&list.chunks),
            encoding,
            output_resolve: target.encode_output,
            output_copyable: target.copyable,
        });
        Ok(MetalEncodedFrame { profile, receipts, presentation })
    }
}
