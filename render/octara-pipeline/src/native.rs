//! Native frame projection and publication.

mod engine;

#[cfg(feature = "a11y")]
use crate::a11y::{AccessKitProjector, AccessPublication, AccessibilityCommit, AccessibilityContext, AccessibilityWork};
use crate::flat_tree::{FlatTree, FlatTreeMetrics, InputProjection};
use crate::gpu_emit::{BuildOptions, GpuEmitter, GpuProjection, source_point, world_rect};
use crate::layout::LayoutKernel;
use crate::telemetry::{ProjectionProfile, WorkCounters};
use crate::text::TextEngine;
use octara_model::geometry::{LayoutBox, Point, Rect, WindowViewport};
use octara_model::identity::{EntityMap, FencingClock, FencingEpoch, MeasureTicket, NativeId, ViewportRev, WindowRev};
use octara_model::input::{ContactTarget, HostReply};
use octara_model::native::{NativeChange, NativeMeasureRequest, NativeMeasureTicket, NativePlacement, TypedNativeProps};
use octara_model::paint::FontData;
use octara_model::semantics::TextClip;
use octara_model::telemetry::{
    CpuTimer, FrameBackend, FrameCapabilities, FrameStageTimings, FrameWork, LayoutWork, PaintMetrics, TextWork,
};
use octara_model::text::{TextGeometry, TextPreShaper};
use octara_model::window::WindowMaterial;
use octara_render::abi::WorldSpatial;
#[cfg(feature = "a11y")]
use octara_runtime::engine::AccessibilityConsumer;
use octara_runtime::engine::ScrollRange;
use octara_runtime::{CommitOutput, HostEngine, ProjectError, ProjectFeedback};
use octara_tree::arbiter::{ScrollbarHit, ScrollbarKey};
use octara_tree::{NodeId, NodeKind, Tree, TreeDelta};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default)]
pub struct NativeEngineConfig {
    /// Verify incremental geometry and sampled hits against an independent cold layout.
    pub check_layout_cache: bool,
    pub check_paint_cache: bool,
    #[cfg(feature = "a11y")]
    pub check_a11y_cache: bool,
    pub system_fonts: bool,
    pub reduced_motion: bool,
    pub transparent_window: bool,
    pub supports_window_vibrancy: bool,
}

/// A published native frame. Accessibility, native placements and paint use the same geometry.
pub struct NativeFrame {
    pub number: u64,
    pub epoch: FencingEpoch,
    pub sampled_at: std::time::Duration,
    pub viewport: WindowViewport,
    pub scene_revision: u64,
    /// Cumulative text work through this publication, including its projection rounds.
    pub text_work: TextWork,
    #[cfg(feature = "a11y")]
    /// The incremental accessibility update, if this frame changed the active tree.
    pub accessibility: Option<Arc<accesskit::TreeUpdate>>,
    pub native_changes: Vec<NativeChange>,
    /// The session and revision that produced the caret and text geometry.
    pub editor_stamp: Option<(octara_model::identity::EditorSessionId, u64)>,
    pub editor_caret: Option<Rect>,
    pub editor_geometry: Option<TextGeometry>,
    pub measurements: Vec<NativeMeasureRequest>,
}

/// Allows a platform event loop to consume native-only frame information after Publish.
#[derive(Clone, Default)]
pub struct NativePublication {
    state: Arc<Mutex<NativePublicationState>>,
    world_reader: Rc<RefCell<Option<Box<WorldReader>>>>,
    #[cfg(feature = "a11y")]
    accessibility: AccessPublication,
    clock: FencingClock,
}

type WorldReader = dyn Fn(&mut dyn FnMut(u64, &[WorldSpatial]));

#[derive(Default)]
struct NativePublicationState {
    frame: Option<Arc<NativeFrame>>,
    projection: GpuProjection,
    pending_native_changes: Option<Vec<NativeChange>>,
    geometry_floor: FencingEpoch,
}

impl NativePublication {
    /// Retain native lifecycle and active accessibility deltas for window delivery.
    pub fn for_window_host() -> Self {
        Self {
            #[cfg(feature = "a11y")]
            accessibility: AccessPublication::for_window_host(),
            state: Arc::new(Mutex::new(NativePublicationState { pending_native_changes: Some(Vec::new()), ..Default::default() })),
            ..Self::default()
        }
    }

    pub fn latest(&self) -> Option<Arc<NativeFrame>> {
        self.state.lock().expect("native publication").frame.clone()
    }

    /// Borrow the persistent scene after its latest transaction has committed.
    pub fn with_gpu_scene<R>(&self, read: impl FnOnce(&GpuProjection, u64) -> R) -> Option<R> {
        let state = self.state.lock().expect("native publication");
        state.frame.as_ref()?;
        Some(read(&state.projection, state.projection.revision()))
    }

    /// Install a scoped view of completed shared GPU geometry on the owning host thread.
    pub fn set_world_reader(&self, reader: impl Fn(&mut dyn FnMut(u64, &[WorldSpatial])) + 'static) {
        *self.world_reader.borrow_mut() = Some(Box::new(reader));
    }

    fn read_world<R>(&self, read: impl FnOnce(&[WorldSpatial]) -> R) -> Option<R> {
        let reader = self.world_reader.borrow();
        let reader = reader.as_ref()?;
        let mut read = Some(read);
        let mut output = None;
        reader(&mut |_, world| output = read.take().map(|read| read(world)));
        output
    }

    pub fn epoch(&self) -> FencingEpoch {
        self.clock.current()
    }

    pub fn fencing_clock(&self) -> FencingClock {
        self.clock.clone()
    }

    /// Invalidate the previous geometry before a new viewport can be projected.
    pub fn invalidate_geometry(&self) -> FencingEpoch {
        let mut state = self.state.lock().expect("native publication");
        let epoch = self.clock.advance();
        state.geometry_floor = epoch;
        epoch
    }

    pub fn take_native_changes(&self) -> Vec<NativeChange> {
        self.state.lock().expect("native publication").pending_native_changes.as_mut().map(std::mem::take).unwrap_or_default()
    }
}

#[cfg(feature = "a11y")]
impl NativePublication {
    /// Build a complete snapshot of the active AccessKit tree.
    pub fn snapshot_full(&self) -> Option<accesskit::TreeUpdate> {
        self.accessibility.snapshot_full()
    }

    pub fn accessibility_work(&self) -> AccessibilityWork {
        self.accessibility.work()
    }

    /// Drain active platform updates in committed frame order.
    pub fn take_accessibility_updates(&self) -> Vec<(u64, Arc<accesskit::TreeUpdate>)> {
        self.accessibility.take_platform_updates()
    }

    /// Drain the same platform queue with each update's committed scope and scale.
    pub fn take_accessibility_commits(&self) -> Vec<AccessibilityCommit> {
        self.accessibility.take_platform_commits()
    }

    /// Publish changed platform accessibility bounds from a completed frame.
    pub fn update_accessibility_world(&self, native_revision: u64, rendered_frame: u64, world: &[WorldSpatial]) -> bool {
        self.accessibility.update_world(native_revision, rendered_frame, world)
    }

    /// Scope and scale of the tree returned by `snapshot_full`.
    pub fn accessibility_context(&self) -> Option<AccessibilityContext> {
        self.accessibility.context()
    }

    /// Resolve an exposed, committed platform node to a guarded runtime target.
    pub fn accessibility_target(&self, id: accesskit::NodeId) -> Option<octara_model::identity::TargetGuard> {
        self.accessibility.target(id)
    }

    /// Check whether the current committed target still exposes a platform action.
    pub fn accessibility_supports_action(&self, target: octara_model::identity::TargetGuard, action: accesskit::Action) -> bool {
        self.accessibility.supports_action(target, action)
    }

    pub fn accessibility_node(&self, id: accesskit::NodeId) -> Option<NodeId> {
        self.accessibility.node(id)
    }

    pub fn accessibility_host_action(&self, tree: &Tree, request: accesskit::ActionRequest) -> Option<HostReply> {
        self.accessibility.host_action(tree, request)
    }
}

struct StagedFrame {
    viewport: WindowViewport,
    sampled_at: std::time::Duration,
    editor_stamp: Option<(octara_model::identity::EditorSessionId, u64)>,
    editor_caret: Option<Rect>,
    editor_geometry: Option<TextGeometry>,
}

pub struct NativeEngine {
    config: NativeEngineConfig,
    window_active: bool,
    vibrant_window: bool,
    pub(super) layout: LayoutKernel,
    flat: FlatTree,
    pub(super) text: TextEngine,
    emitter: GpuEmitter,
    frame_interval: Option<Duration>,
    #[cfg(feature = "a11y")]
    accessibility: AccessKitProjector,
    native: NativeViews,
    frame: u64,
    committed_scale: f32,
    committed_at: Duration,
    interaction_time: Option<Duration>,
    publication: NativePublication,
    frame_pool: PublicationPool,
    staged: Option<StagedFrame>,
    frame_backend: FrameBackend,
    profile: Option<ProjectionProfile>,
}

impl NativeEngine {
    pub fn new(config: NativeEngineConfig) -> Self {
        Self::with_publication(config, NativePublication::default())
    }

    pub fn with_publication(config: NativeEngineConfig, publication: NativePublication) -> Self {
        Self {
            config,
            window_active: true,
            vibrant_window: false,
            layout: LayoutKernel::default(),
            flat: FlatTree::default(),
            text: TextEngine::new(config.system_fonts),
            emitter: GpuEmitter::default(),
            frame_interval: None,
            #[cfg(feature = "a11y")]
            accessibility: AccessKitProjector::new(publication.accessibility.clone()),
            native: NativeViews::default(),
            frame: 0,
            committed_scale: 1.0,
            committed_at: Duration::ZERO,
            interaction_time: None,
            publication,
            frame_pool: PublicationPool::default(),
            staged: None,
            frame_backend: FrameBackend::NativeProjection,
            profile: None,
        }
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

    fn check_layout(&self, tree: &Tree, cold: &LayoutKernel, cold_text: &TextEngine) {
        let mut cold_flat = FlatTree::default();
        cold_flat.project(tree, &TreeDelta::default(), cold, None);
        let incremental_flat = self.flat.fork_for_layout_check();
        for (node, _) in tree.nodes().filter(|(node, _)| tree.is_live(*node)) {
            assert_eq!(self.layout.geometry(node), cold.geometry(node), "layout box for {node:?}");
            assert_eq!(self.layout.bounds(node), cold.bounds(node), "world bounds for {node:?}");
            assert_eq!(self.layout.content_bounds(node), cold.content_bounds(node), "content bounds for {node:?}");
            assert_eq!(self.layout.clip(node), cold.clip(node), "clip for {node:?}");
            assert_eq!(self.layout.scroll_range(node), cold.scroll_range(node), "scroll range for {node:?}");
            assert_eq!(self.layout.scroll_offset(node), cold.scroll_offset(node), "scroll offset for {node:?}");
            if let (Some(bounds), Some(clip)) = (cold.bounds(node), cold.clip(node)) {
                let visible = bounds.intersect(&clip);
                if !visible.is_empty() {
                    let point = Point::new(visible.x + visible.w * 0.5, visible.y + visible.h * 0.5);
                    assert_eq!(
                        incremental_flat.projection(&self.layout, f64::INFINITY).hit(tree, &self.text, point),
                        cold_flat.projection(cold, f64::INFINITY).hit(tree, cold_text, point),
                        "flat hit for {node:?} at {point:?}"
                    );
                }
            }
        }
    }

    pub fn publication(&self) -> NativePublication {
        self.publication.clone()
    }

    /// Change the motion policy used by the next projection.
    pub fn set_reduced_motion(&mut self, reduced_motion: bool) {
        self.config.reduced_motion = reduced_motion;
    }

    pub fn drawings_compiled(&self) -> u64 {
        self.emitter.metrics().drawings_compiled
    }

    pub fn layout_work(&self) -> LayoutWork {
        self.layout.work()
    }

    pub fn flat_tree_metrics(&self) -> FlatTreeMetrics {
        self.flat.metrics()
    }

    pub fn text_work(&self) -> TextWork {
        self.text.work()
    }

    pub fn paint_metrics(&self) -> PaintMetrics {
        self.emitter.metrics()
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

    pub fn text_hit(&self, node: NodeId, pos: Point) -> Option<usize> {
        self.text.hit_text(node, &self.layout, self.text_source_point(node, pos, true)?).map(|(byte, _)| byte)
    }

    fn text_source_point(&self, node: NodeId, pos: Point, visible: bool) -> Option<Point> {
        let projection = self.input_projection(self.input_time());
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

    fn input_projection(&self, now: Duration) -> InputProjection<'_> {
        self.flat.projection(&self.layout, now.as_secs_f64())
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

#[derive(Default)]
struct PublicationPool {
    slots: Vec<Arc<NativeFrame>>,
    evict: usize,
}

impl PublicationPool {
    fn store(&mut self, frame: NativeFrame) -> Arc<NativeFrame> {
        const MAX_FRAMES: usize = 128;
        for slot in self.slots.iter_mut().rev() {
            if let Some(available) = Arc::get_mut(slot) {
                *available = frame;
                return Arc::clone(slot);
            }
        }
        let frame = Arc::new(frame);
        if self.slots.len() == MAX_FRAMES {
            self.slots[self.evict] = Arc::clone(&frame);
            self.evict = (self.evict + 1) % MAX_FRAMES;
        } else {
            self.slots.push(Arc::clone(&frame));
        }
        frame
    }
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
