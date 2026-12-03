//! Native frame projection and publication.

mod engine;
mod sample;

pub use sample::{
    DrawObservation, DrawRole, EmitError, FramePublication, HitWorld, NativeHitRegions, ObservedFrame, PlacementPlan, SampleError,
    SampleStamp, SampledFrame,
};

#[cfg(feature = "a11y")]
use crate::a11y::{AccessKitProjector, AccessPublication, AccessibilityCommit, AccessibilityContext, AccessibilityWork};
use crate::gpu_emit::{BuildOptions, GpuEmitter, GpuProjection, source_point, world_rect};
use crate::interaction::{InputProjection, InteractionGeometry};
use crate::layout::LayoutKernel;
use crate::telemetry::{ProjectionProfile, WorkCounters};
use crate::text::TextEngine;
use octara_core::model::geometry::{LayoutBox, Point, Rect, WindowViewport};
use octara_core::model::identity::{EntityMap, FencingEpoch, MeasureTicket, NativeId, ViewportRev, WindowRev};
use octara_core::model::input::{ContactTarget, HostReply};
use octara_core::model::native::{NativeChange, NativeMeasureRequest, NativeMeasureTicket, NativePlacement, TypedNativeProps};
use octara_core::model::paint::FontData;
use octara_core::model::semantics::TextClip;
use octara_core::model::telemetry::{
    CpuTimer, FrameBackend, FrameCapabilities, FrameStageTimings, FrameWork, LayoutWork, PaintMetrics, TextWork,
};
use octara_core::model::text::{TextGeometry, TextPreShaper};
use octara_core::model::window::WindowMaterial;
#[cfg(feature = "a11y")]
use octara_core::runtime::engine::AccessibilityConsumer;
use octara_core::runtime::engine::ScrollRange;
use octara_core::runtime::{CommitOutput, HostEngine, ProjectError, ProjectFeedback};
use octara_core::tree::arbiter::{ScrollbarHit, ScrollbarKey};
use octara_core::tree::{NodeId, NodeKind, Tree, TreeDelta};
use octara_render::abi::WorldSpatial;
use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default)]
pub struct NativeEngineConfig {
    /// Verify incremental geometry against an independent cold layout.
    pub check_layout_cache: bool,
    #[cfg(feature = "a11y")]
    pub check_a11y_cache: bool,
    pub system_fonts: bool,
    pub reduced_motion: bool,
    pub transparent_window: bool,
    pub supports_window_vibrancy: bool,
}

/// A published native frame. Accessibility, native placements and paint use the same geometry.
pub struct NativeFrame {
    pub tree: octara_core::model::identity::TreeId,
    pub number: u64,
    pub epoch: FencingEpoch,
    pub sampled_at: std::time::Duration,
    pub viewport: WindowViewport,
    pub scene_revision: u64,
    pub has_native_cutout: bool,
    /// Cumulative text work through this publication, including its projection rounds.
    pub text_work: TextWork,
    #[cfg(feature = "a11y")]
    /// The incremental accessibility update, if this frame changed the active tree.
    pub accessibility: Option<Arc<accesskit::TreeUpdate>>,
    /// The session and revision that produced the caret and text geometry.
    pub editor_stamp: Option<(octara_core::model::identity::EditorSessionId, u64)>,
    pub editor_caret: Option<Rect>,
    pub editor_geometry: Option<TextGeometry>,
    pub measurements: Vec<NativeMeasureRequest>,
}

type WorldReader = dyn Fn(&mut dyn FnMut(u64, &[WorldSpatial]));

pub struct NativeEngine {
    config: NativeEngineConfig,
    window_active: bool,
    vibrant_window: bool,
    pub(super) layout: LayoutKernel,
    interaction: InteractionGeometry,
    pub(super) text: TextEngine,
    emitter: GpuEmitter,
    direct: Option<Box<sample::SampleCache>>,
    direct_rendering: bool,
    query_cache: sample::QueryCache,
    submitted: Option<Box<(octara_core::model::identity::FrameStamp, FramePublication)>>,
    scrollbar_focus: sample::ScrollbarFocus,
    frame_interval: Option<Duration>,
    #[cfg(feature = "a11y")]
    accessibility: AccessKitProjector,
    native: NativeViews,
    frame: u64,
    committed_scale: f32,
    committed_at: Duration,
    interaction_time: Option<Duration>,
    projection: GpuProjection,
    latest: Option<NativeFrame>,
    pending_native_changes: Vec<NativeChange>,
    staged_scene_inputs: TreeDelta,
    pending_scene_inputs: TreeDelta,
    scene_writes_pending: bool,
    scene_stage_deferred: bool,
    #[cfg(feature = "a11y")]
    access: AccessPublication,
    clock: Cell<FencingEpoch>,
    geometry_floor: Cell<FencingEpoch>,
    world_reader: Option<Box<WorldReader>>,
    frame_backend: FrameBackend,
    profile: Option<ProjectionProfile>,
}

impl NativeEngine {
    pub fn new(config: NativeEngineConfig) -> Self {
        Self::with_scene(config, octara_render::GpuScene::default())
    }

    /// Use direct frame streams as the only paint output for this window.
    pub fn direct(config: NativeEngineConfig) -> Self {
        let mut engine = Self::new(config);
        engine.direct_rendering = true;
        engine.direct = Some(Box::default());
        engine
    }

    pub fn uses_direct_rendering(&self) -> bool {
        self.direct_rendering
    }

    pub fn with_scene(config: NativeEngineConfig, scene: octara_render::GpuScene) -> Self {
        #[cfg(feature = "a11y")]
        let access = AccessPublication::for_window_host();
        Self {
            config,
            window_active: true,
            vibrant_window: false,
            layout: LayoutKernel::default(),
            interaction: InteractionGeometry::default(),
            text: TextEngine::new(config.system_fonts),
            emitter: GpuEmitter::default(),
            direct: None,
            direct_rendering: false,
            query_cache: sample::QueryCache::default(),
            submitted: None,
            scrollbar_focus: sample::ScrollbarFocus::default(),
            frame_interval: None,
            #[cfg(feature = "a11y")]
            accessibility: AccessKitProjector::new(access.clone()),
            native: NativeViews::default(),
            frame: 0,
            committed_scale: 1.0,
            committed_at: Duration::ZERO,
            interaction_time: None,
            projection: GpuProjection::with_scene(scene),
            latest: None,
            pending_native_changes: Vec::new(),
            staged_scene_inputs: TreeDelta::default(),
            pending_scene_inputs: TreeDelta::default(),
            scene_writes_pending: false,
            scene_stage_deferred: false,
            #[cfg(feature = "a11y")]
            access,
            clock: Cell::default(),
            geometry_floor: Cell::default(),
            world_reader: None,
            frame_backend: FrameBackend::NativeProjection,
            profile: None,
        }
    }

    fn scene_options(&self, viewport: WindowViewport, now: f64) -> BuildOptions {
        BuildOptions {
            viewport,
            now,
            window_active: self.window_active,
            transparent: self.config.transparent_window || self.vibrant_window,
            reduced_motion: self.config.reduced_motion,
            hovered: None,
            dragged: None,
        }
    }

    /// Install logical edits after the last command using the authored pages has retired.
    pub fn flush_scene_updates(&mut self, tree: &Tree) -> Result<bool, ProjectError> {
        if self.direct_rendering || !self.scene_writes_pending {
            return Ok(true);
        }
        if !self.projection.scene.pages_writable() {
            return Ok(false);
        }
        let frame = self.latest.as_ref().expect("deferred scene has a logical frame");
        let options = self.scene_options(frame.viewport, frame.sampled_at.as_secs_f64());
        if let Err(error) = self.emitter.project(&self.projection, tree, &self.pending_scene_inputs, &self.layout, &mut self.text, options)
        {
            self.emitter.rollback();
            return Err(ProjectError(error.to_string()));
        }
        self.emitter.commit(&mut self.projection, tree, self.frame);
        self.latest.as_mut().expect("deferred scene has a logical frame").scene_revision = self.projection.revision();
        self.pending_scene_inputs.clear_scene_inputs();
        self.scene_writes_pending = false;
        Ok(true)
    }

    #[cfg(feature = "a11y")]
    fn semantic_workers(&self) -> octara_core::runtime::task::WorkerPool {
        use octara_core::runtime::task::WorkerPool;
        #[cfg(not(target_family = "wasm"))]
        if self.layout.parallel {
            return WorkerPool::native();
        }
        WorkerPool::inline()
    }

    pub fn with_telemetry_backend(mut self, backend: FrameBackend) -> Self {
        self.frame_backend = backend;
        self
    }

    /// Use persistent native layout workers for independent subtree batches.
    pub fn with_parallel_layout(mut self) -> Self {
        self.layout.parallel = true;
        self
    }

    fn work_counters(&self) -> WorkCounters {
        WorkCounters { layout: self.layout_work(), text: self.text_work(), paint: self.paint_metrics() }
    }

    fn check_layout(&self, tree: &Tree, cold: &LayoutKernel) {
        for (node, _) in tree.nodes().filter(|(node, _)| tree.is_live(*node)) {
            assert_eq!(self.layout.geometry(node), cold.geometry(node), "layout box for {node:?}");
            assert_eq!(self.layout.bounds(node), cold.bounds(node), "world bounds for {node:?}");
            assert_eq!(self.layout.content_bounds(node), cold.content_bounds(node), "content bounds for {node:?}");
            assert_eq!(self.layout.clip(node), cold.clip(node), "clip for {node:?}");
            assert_eq!(self.layout.scroll_range(node), cold.scroll_range(node), "scroll range for {node:?}");
            assert_eq!(self.layout.scroll_offset(node), cold.scroll_offset(node), "scroll offset for {node:?}");
        }
    }

    pub fn latest(&self) -> Option<&NativeFrame> {
        self.latest.as_ref()
    }

    /// The native scene and its geometry are owned by this window engine.
    pub fn projection(&self) -> &GpuProjection {
        &self.projection
    }

    pub fn with_gpu_scene<R>(&self, read: impl FnOnce(&GpuProjection, u64) -> R) -> Option<R> {
        self.latest.as_ref()?;
        (!self.direct_rendering).then(|| read(&self.projection, self.projection.revision()))
    }

    pub fn take_native_changes(&mut self, destination: &mut Vec<NativeChange>) {
        destination.clear();
        std::mem::swap(destination, &mut self.pending_native_changes);
    }

    pub fn epoch(&self) -> FencingEpoch {
        self.clock.get()
    }

    fn advance_epoch(&self) -> FencingEpoch {
        let epoch = self.clock.get().advance();
        self.clock.set(epoch);
        epoch
    }

    pub fn invalidate_geometry(&self) -> FencingEpoch {
        let epoch = self.advance_epoch();
        self.geometry_floor.set(epoch);
        epoch
    }

    pub fn set_world_reader(&mut self, read: Box<WorldReader>) {
        self.world_reader = Some(read);
    }

    fn read_world<R>(&self, read: impl FnOnce(&[WorldSpatial]) -> R) -> Option<R> {
        let mut read = Some(read);
        let mut output = None;
        self.world_reader.as_ref()?(&mut |_, world| output = read.take().map(|read| read(world)));
        output
    }

    /// Change the motion policy used by the next projection.
    pub fn set_reduced_motion(&mut self, reduced_motion: bool) {
        self.config.reduced_motion = reduced_motion;
    }

    pub fn drawings_compiled(&self) -> u64 {
        self.paint_metrics().drawings_compiled
    }

    pub fn layout_work(&self) -> LayoutWork {
        self.layout.work()
    }

    pub fn text_work(&self) -> TextWork {
        self.text.work()
    }

    pub fn paint_metrics(&self) -> PaintMetrics {
        if self.direct_rendering {
            self.direct.as_ref().map_or_else(PaintMetrics::default, |direct| direct.metrics)
        } else {
            self.emitter.metrics()
        }
    }

    /// Register a font and its supported script tags before mounting application windows.
    pub fn register_font(&mut self, data: Arc<[u8]>, scripts: &[[u8; 4]]) {
        self.register_font_data(data.into(), scripts);
    }

    /// Register embedded or externally owned bytes without copying the font into the heap.
    pub fn register_font_data(&mut self, data: FontData, scripts: &[[u8; 4]]) {
        self.text.register_font(data, scripts);
    }

    /// Map an immutable font asset from disk and register its script fallbacks.
    ///
    /// # Safety
    ///
    /// The file must stay unchanged and untruncated while the engine or any of
    /// its published frames can still reference it. Replacing the path
    /// atomically leaves the original file backing the mapping intact.
    #[cfg(any(unix, windows))]
    pub unsafe fn register_font_file(&mut self, path: &std::path::Path, scripts: &[[u8; 4]]) -> std::io::Result<()> {
        // SAFETY: The caller guarantees the lifetime and immutability of the file.
        let data = unsafe { crate::text::map_font(path)? };
        if !self.text.register_font(data, scripts) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "No usable font faces in asset"));
        }
        Ok(())
    }

    pub fn text_hit(&self, tree: &Tree, node: NodeId, pos: Point) -> Option<usize> {
        if self.uses_logical_input() {
            let source =
                self.logical_input(tree, self.input_time(), |geometry| geometry.text_source_point(node, pos, &self.layout, true))??;
            return self.text.hit_text(node, &self.layout, source).map(|(byte, _)| byte);
        }
        self.text.hit_text(node, &self.layout, self.text_source_point(tree, node, pos, true)?).map(|(byte, _)| byte)
    }

    fn text_source_point(&self, tree: &Tree, node: NodeId, pos: Point, visible: bool) -> Option<Point> {
        let projection = self.input_projection(tree, self.input_time());
        let mut pos = if visible { projection.visible_source_point(node, pos)? } else { projection.source_point(node, pos)? };
        if self.text.scroll_clip(node).is_some() {
            let ancestor = projection.scroll_shift(node).y;
            let own = projection.offset(node);
            let baseline = self.layout.visual_scroll_offset(node);
            pos.x += own.x - baseline.x;
            pos.y += self.layout.scroll_aligned_y(ancestor) - self.layout.scroll_aligned_y(ancestor - own.y) - baseline.y;
        }
        Some(pos)
    }

    fn input_time(&self) -> Duration {
        self.interaction_time.unwrap_or(self.committed_at)
    }

    fn input_projection<'a>(&'a self, tree: &'a Tree, now: Duration) -> InputProjection<'a> {
        self.interaction.projection(tree, &self.layout, now.as_secs_f64())
    }

    pub fn text_vertical(&self, node: NodeId, byte: usize, direction: i32, column: Option<f32>) -> Option<(usize, f32)> {
        self.text.vertical_byte(node, &self.layout, byte, direction, column)
    }
}

#[cold]
#[inline(never)]
fn timestamp_error() -> ProjectError {
    ProjectError("native projection requires a nonnegative monotonic timestamp".into())
}

#[cold]
#[inline(never)]
fn viewport_error() -> ProjectError {
    ProjectError("native viewport requires nonnegative finite size and positive finite scale".into())
}

struct NativeView {
    revision: u64,
    kind: &'static str,
    props: TypedNativeProps,
    placement: NativePlacement,
    viewport: WindowViewport,
}

#[derive(Default)]
struct NativeViews {
    committed: EntityMap<NativeView>,
    staged: EntityMap<NativeView>,
    pending_measurements: EntityMap<NativeMeasureTicket>,
    staged_measurements: Vec<NativeMeasureRequest>,
    viewport: Option<WindowViewport>,
    viewport_rev: ViewportRev,
    request: u64,
}

impl NativeViews {
    fn project(&mut self, tree: &Tree, layout: &LayoutKernel, viewport: WindowViewport) {
        if self.viewport != Some(viewport) {
            if self.viewport.is_some() {
                self.viewport_rev.0 = self.viewport_rev.0.checked_add(1).expect("native viewport identity exhausted");
            }
            self.viewport = Some(viewport);
        }
        self.staged.clear();
        self.staged_measurements.clear();
        for node in tree.native_nodes() {
            let native = tree.native(node).expect("indexed native content");
            let Some(props) = &native.props else { continue };
            let rect = layout.bounds(node).unwrap_or_default();
            let clip = layout.clip(node).unwrap_or_else(|| viewport.visible_bounds());
            let visual = tree.visual(node);
            self.staged.insert(
                node,
                NativeView {
                    revision: native.props_rev,
                    kind: native.kind,
                    props: props.clone(),
                    viewport,
                    placement: NativePlacement {
                        id: NativeId::from(node),
                        slot: native.slot,
                        rect,
                        radius: crate::gpu_emit::radius(visual, rect),
                        clip,
                        clip_radius: 0.0,
                        opacity: visual.opacity,
                        visible: tree.is_shown(node) && !rect.intersect(&clip).is_empty() && visual.opacity > 0.0,
                    },
                },
            );

            if self.committed.get(node).is_none_or(|previous| previous.revision != native.props_rev || previous.viewport != viewport) {
                self.request = self.request.checked_add(1).expect("native measure request identity exhausted");
                self.staged_measurements.push(NativeMeasureRequest {
                    ticket: NativeMeasureTicket {
                        epoch: FencingEpoch::default(),
                        measure: MeasureTicket {
                            tree: tree.id(),
                            window_rev: WindowRev { tree: tree.revision(), viewport: self.viewport_rev },
                            request: self.request,
                        },
                        node,
                        props_rev: native.props_rev,
                    },
                    kind: native.kind.to_owned(),
                    slot: native.slot,
                    props: Some(props.clone()),
                    viewport,
                });
            }
        }
        self.staged_measurements.sort_by_key(|request| request.ticket.node);
    }

    fn commit(&mut self, epoch: FencingEpoch) -> (Vec<NativeChange>, Vec<NativeMeasureRequest>) {
        let mut changes = Vec::new();
        let mut retired: Vec<_> = self.committed.keys().filter(|&node| !self.staged.contains_key(node)).collect();
        retired.sort_unstable();
        for node in retired {
            self.pending_measurements.remove(node);
            changes.push(NativeChange::Destroy { id: NativeId::from(node) });
        }
        let mut nodes: Vec<_> = self.staged.keys().collect();
        nodes.sort_unstable();
        let mut placements = Vec::new();
        for node in nodes {
            let current = &self.staged[node];
            let id = current.placement.id;
            match self.committed.get(node) {
                None => changes.push(NativeChange::Create {
                    id,
                    kind: current.kind.into(),
                    slot: current.placement.slot,
                    props: current.props.clone(),
                }),
                Some(previous) if previous.revision != current.revision => {
                    changes.push(NativeChange::Update { id, props: current.props.clone() });
                }
                _ => {}
            }
            if self.committed.get(node).is_none_or(|previous| previous.placement != current.placement) {
                placements.push(current.placement.clone());
            }
        }
        if !placements.is_empty() {
            changes.push(NativeChange::Place { placements });
        }
        let mut measurements = std::mem::take(&mut self.staged_measurements);
        for request in &mut measurements {
            request.ticket.epoch = epoch;
            self.pending_measurements.insert(request.ticket.node, request.ticket);
        }
        std::mem::swap(&mut self.committed, &mut self.staged);
        (changes, measurements)
    }

    fn accept_measurement(&mut self, ticket: NativeMeasureTicket) -> bool {
        if self.pending_measurements.get(ticket.node) != Some(&ticket) {
            return false;
        }
        self.pending_measurements.remove(ticket.node);
        true
    }

    fn rollback(&mut self) {
        self.staged.clear();
        self.staged_measurements.clear();
    }
}

#[cfg(feature = "a11y")]
impl NativeEngine {
    /// Build a complete snapshot of the active AccessKit tree.
    pub fn snapshot_full(&self) -> Option<accesskit::TreeUpdate> {
        if self.direct_rendering {
            return Some(self.submitted()?.1.accessibility_commit()?.update.as_ref().clone());
        }
        self.access.snapshot_full()
    }

    pub fn accessibility_work(&self) -> AccessibilityWork {
        self.access.work()
    }

    /// Drain active platform updates in committed frame order.
    pub fn take_accessibility_updates(&self) -> Vec<(u64, Arc<accesskit::TreeUpdate>)> {
        self.access.take_platform_updates()
    }

    /// Drain the same platform queue with each update's committed scope and scale.
    pub fn take_accessibility_commits(&self) -> Vec<AccessibilityCommit> {
        self.access.take_platform_commits()
    }

    /// Keep platform updates scoped to the scene which actually submitted.
    pub fn coalesce_accessibility_for_submission(&self, stamp: octara_core::model::identity::FrameStamp) {
        if !self.direct_rendering
            && self.latest.as_ref().is_some_and(|frame| frame.number == stamp.native_rev && frame.epoch == stamp.epoch)
        {
            self.access.coalesce_for_submission(stamp.tree, stamp.native_rev);
        }
    }

    /// Publish changed platform accessibility bounds from a completed frame.
    pub fn update_accessibility_world(&self, native_revision: u64, rendered_frame: u64, world: &[WorldSpatial]) -> bool {
        self.access.update_world(native_revision, rendered_frame, world)
    }

    /// Scope and scale of the tree returned by `snapshot_full`.
    pub fn accessibility_context(&self) -> Option<AccessibilityContext> {
        if self.direct_rendering {
            return Some(self.submitted()?.1.accessibility_commit()?.context);
        }
        self.access.context()
    }

    /// Resolve an exposed, committed platform node to a guarded runtime target.
    pub fn accessibility_target(&self, id: accesskit::NodeId) -> Option<octara_core::model::identity::TargetGuard> {
        self.access.target(id)
    }

    /// Check whether the current committed target still exposes a platform action.
    pub fn accessibility_supports_action(&self, target: octara_core::model::identity::TargetGuard, action: accesskit::Action) -> bool {
        self.access.supports_action(target, action)
    }

    pub fn accessibility_node(&self, id: accesskit::NodeId) -> Option<NodeId> {
        self.access.node(id)
    }

    pub fn accessibility_host_action(&self, tree: &Tree, request: accesskit::ActionRequest) -> Option<HostReply> {
        self.access.host_action(tree, request)
    }
}
