//! Per-window negotiation of surfaces, frame admission and native publication.

mod gpu_pressure;
mod hit_routing;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod media_overlay;
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
mod outlines;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use outlines::tests as outline_test_fixture;
mod pacing;
mod render;
pub(crate) use render::{FrameOutcome, WakeRegistration};
#[path = "os/surface_session.rs"]
mod surface;

use crate::os::{
    ActiveEditorView, DrawableAcquisition, FrameClockActivity, NativeDrawnFrame, NativeGpuContext, NativeSurfaceSession, OsWindow,
};
use crate::presentation::{PendingNativeViews, Presentation};
use octara::module::{ModuleDispatcher, NativeViewInstance, NativeViewMounts};
use octara::runtime::engine::AccessibilityConsumer;
use octara::runtime::{AppRuntime, WindowId, WindowRuntime};
use octara::tree::editor::EditorSession;
use octara::tree::resolve_cursor;
use octara_core::model::geometry::{Point, Size, WindowViewport};
use octara_core::model::identity::TargetGuard;
use octara_core::model::input::{CursorStyle, DroppedFile, Modifiers};
use octara_core::model::native::NativeChange;
use octara_core::model::telemetry::FrameTelemetryTicket;
use octara_core::model::theme::{ColorToken, Theme};
use octara_core::model::window::WindowChrome;
use octara_pipeline::{NativeEngine, NativeFrame};
use octara_render::OutputColor;
use octara_render::{device::DeviceGeneration, presentation::FrameProgress};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct PendingDraw {
    frame: NativeDrawnFrame,
    pointer_px: [f32; 2],
    telemetry: Option<FrameTelemetryTicket>,
    budget: Duration,
    deadline: Option<Instant>,
    admitted_at: Instant,
    resizing: bool,
}

#[derive(Clone, Copy)]
struct SurfaceInfo {
    color: OutputColor,
    extent: [u32; 2],
}

#[derive(Clone, Copy)]
pub(crate) struct DisplayPulse {
    pub target: Instant,
    pub received_at: Instant,
    pub interval: Duration,
}

#[derive(Clone, Copy)]
pub(crate) enum DrawTrigger {
    Redraw(Instant),
    ResizeEnd(Instant),
    Display(DisplayPulse),
}

impl DrawTrigger {
    pub fn target(self) -> Instant {
        match self {
            Self::Redraw(target) | Self::ResizeEnd(target) => target,
            Self::Display(pulse) => pulse.target,
        }
    }
}

pub(crate) struct DrawTime {
    pub sample: Duration,
    pub now: Instant,
    pub started: Instant,
    pub trigger: DrawTrigger,
    pub interval: Duration,
    pub trace_stages: bool,
}

pub(crate) struct FileDrop {
    pub target: Option<TargetGuard>,
    pub files: Vec<DroppedFile>,
}

pub(crate) struct HostWindow {
    pub id: WindowId,
    pub native_mounts: NativeViewMounts,
    pending_module_views: PendingNativeViews<Box<dyn NativeViewInstance>>,
    // Drop the surface before releasing the native handles it borrows.
    surface: NativeSurfaceSession,
    pub os: Box<dyn OsWindow>,
    accessibility_active: bool,
    native_changes: Vec<NativeChange>,
    hit_regions: hit_routing::HitRegions,
    scene_has_tracks: bool,
    pub synchronized: Option<u64>,
    pub presented: Option<FrameProgress>,
    recent_presented: [Option<FrameProgress>; 4],
    recent_cursor: usize,
    pub pointer: Option<Point>,
    pub pointer_modifiers: Modifiers,
    pub file_drop: Option<FileDrop>,
    pub chrome: WindowChrome,
    pub initial_fullscreen: bool,
    pub service_cleanup: std::collections::HashMap<octara_core::model::ask::ServiceId, crate::os::ServiceCleanup>,
    presentation: Presentation,
    surface_info: Option<SurfaceInfo>,
    requested_size: [u32; 2],
    requested_extent: [u32; 2],
    pending_resize: bool,
    live_resize: bool,
    resize_draw: Option<DrawTrigger>,
    transparent: bool,
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    color_space: octara_core::model::window::WindowColorSpace,
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    outlines: outlines::OutlinePreparation,
    pointer_px: [f32; 2],
    presented_gpu_frame: Option<u64>,
    pacing: pacing::Pacing,
    next_wake_seq: u64,
    gpu_wake: Option<WakeRegistration>,
    clock_activity: FrameClockActivity,
    continuous_input: bool,
    cursor: CursorStyle,
    redraw_at: Option<Instant>,
    suspended: bool,
    application_active: bool,
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    native_visible: bool,
}

impl HostWindow {
    pub fn viewport(&mut self) -> WindowViewport {
        let [width, height] = self.os.physical_size();
        let scale = self.os.scale_factor().max(f32::EPSILON);
        let viewport =
            WindowViewport { size: Size::new(width as f32 / scale, height as f32 / scale), scale, safe_area: None, keyboard_inset: 0.0 };
        self.os.scene().map_or(viewport, |scene| scene.viewport(viewport))
    }

    pub fn surface(&self) -> NativeSurfaceSession {
        self.surface.clone()
    }

    pub fn ready_for_scene_write(&self) -> bool {
        self.surface.ready_for_scene_write()
    }

    pub fn can_configure(&self, now: Instant) -> bool {
        self.configure_needed() && self.redraw_at.is_none_or(|deadline| deadline <= now)
    }

    pub fn install_world_reader(&self, runtime: &mut AppRuntime) {
        runtime.with_host_engine_mut::<NativeEngine, _>(self.id, |_, engine| {
            engine.set_world_reader(self.surface.spatial_reader());
        });
    }

    pub fn needs_unpaced_frame(&mut self, now: Instant) -> bool {
        !self.externally_paced()
            && self.pacing.can_submit()
            && self.redraw_at.is_none_or(|deadline| deadline <= now)
            && self.synchronized.is_some_and(|revision| {
                !self.presentation.presented_revision(revision) || self.gpu_tracks_active() || self.pointer_needs_frame()
            })
    }

    pub fn externally_paced(&mut self) -> bool {
        self.os.presentation().is_some_and(|presentation| presentation.externally_paced())
    }

    pub fn activate_frame_clock(&mut self) -> bool {
        let paced = self.externally_paced();
        if paced && !self.suspended {
            self.set_frame_clock_activity(FrameClockActivity::Interactive);
        }
        paced
    }

    pub fn begin_frame_input(&mut self) -> bool {
        let lead = self.clock_activity == FrameClockActivity::Idle && !self.pending_resize && !self.suspended && !self.configure_needed();
        if self.activate_frame_clock() {
            self.continuous_input = true;
            return lead;
        }
        if !self.suspended {
            self.os.request_redraw();
        }
        false
    }

    pub fn unpaced_input_ready(&mut self) -> bool {
        !self.externally_paced()
    }

    pub fn gpu_tracks_active(&self) -> bool {
        let current = self.presented_gpu_frame;
        let feedback = self.surface.with_completed_spatial(|index, _, feedback| (index, feedback.any_track_active));
        if let Some((index, active)) = feedback
            && current == Some(index)
        {
            return active != 0;
        }
        self.scene_has_tracks
    }

    pub fn poll_gpu_completion(&self) {
        self.surface.poll_completion();
    }

    pub fn synchronize_completed_accessibility(&mut self, runtime: &WindowRuntime) {
        let Some(engine) = runtime.host_engine::<NativeEngine>() else { return };
        let Some(progress) = &self.presented else { return };
        let stamp = progress.stamp();
        if engine.latest().is_none_or(|frame| frame.number != stamp.native_rev) {
            return;
        }
        let Some(completed) = self.surface.with_completed_spatial(|index, world, _| {
            if self.presented_gpu_frame != Some(index) {
                return false;
            }
            self.hit_regions.update(index, engine.projection(), world);
            self.accessibility_active && engine.update_accessibility_world(stamp.native_rev, stamp.frame, world)
        }) else {
            return;
        };
        if completed {
            self.synchronize_accessibility(runtime);
        }
    }

    pub fn end_input_tick(&mut self, dispatched_input: bool) {
        // A quiet tick marks the end of the burst. GPU completion can arrive
        // between packets and must keep the active cadence through that gap.
        self.continuous_input = dispatched_input;
    }

    fn pointer_needs_frame(&self) -> bool {
        let scale = self.os.scale_factor().max(f32::EPSILON);
        let pending = self.pointer.map_or([-1.0; 2], |point| [point.x * scale, point.y * scale]);
        pending != self.pointer_px
    }

    pub fn idle_frame_clock_if_clean(&mut self) {
        let externally_paced = self.externally_paced();
        if self.presented.as_ref().is_none_or(|progress| !externally_paced || progress.scanout_settled())
            && !self.suspended
            && !self.continuous_input
            && !self.pending_resize
            && !self.live_resize
            && !self.configure_needed()
            && !self.gpu_tracks_active()
            && !self.pointer_needs_frame()
            && !self.native_mounts.wants_display_tick()
            && self.synchronized.is_none_or(|revision| self.presentation.presented_revision(revision))
        {
            self.set_frame_clock_activity(FrameClockActivity::Idle);
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    pub fn outlines_ready(&mut self, registration: WakeRegistration) {
        if self.presentation.surface_generation() == registration.surface_generation && self.outlines.accepts_wake(registration) {
            self.request_frame();
        }
    }

    pub fn request_frame(&mut self) {
        if self.suspended {
            return;
        }
        if self.externally_paced() {
            let activity = if self.continuous_input || self.live_resize || self.pending_resize {
                FrameClockActivity::Interactive
            } else {
                FrameClockActivity::Standard
            };
            self.set_frame_clock_activity(activity);
        } else {
            self.os.request_redraw();
        }
    }

    fn set_frame_clock_activity(&mut self, activity: FrameClockActivity) {
        self.clock_activity = activity;
        self.pacing.set_cadence(activity.cadence());
        if let Some(presentation) = self.os.presentation() {
            presentation.set_frame_clock_activity(activity);
        }
    }

    fn configure_needed(&self) -> bool {
        !self.suspended
            && !self.requested_size.contains(&0)
            && (!self.presentation.ready(self.requested_size) || self.surface_info.is_none_or(|info| info.extent != self.requested_extent))
    }

    pub fn mark_resize(&mut self) {
        self.pending_resize = true;
        self.request_frame();
    }

    fn resize_supersedes_frame(&self) -> bool {
        self.pending_resize && (self.os.physical_size() != self.requested_size || self.os.in_live_resize() != self.live_resize)
    }

    pub(super) fn frame_backpressure(&self) -> octara_core::model::frame_pacing::FrameBackpressure {
        self.pacing.backpressure()
    }

    pub fn resize_pending(&self) -> bool {
        self.pending_resize || self.os.physical_size() != self.requested_size
    }

    /// Coalesce drag updates at the display clock and publish the final size as soon as possible.
    pub fn resize_for_frame(&mut self, display_target: Option<DisplayPulse>) -> bool {
        if !self.pending_resize || self.suspended {
            return false;
        }
        let active = self.os.in_live_resize();
        let ending = self.live_resize && !active;
        let externally_paced = self.externally_paced();
        let trigger = if ending && !externally_paced {
            Some(DrawTrigger::ResizeEnd(Instant::now()))
        } else {
            display_target.map(DrawTrigger::Display)
        };
        if trigger.is_none() && externally_paced {
            return false;
        }
        self.pending_resize = false;
        let size = self.os.physical_size();
        if size != self.requested_size || active != self.live_resize {
            self.requested_size = size;
            self.requested_extent =
                self.os.presentation().map_or(size, |presentation| presentation.drawable_extent(size, self.requested_extent, ending));
        }
        self.live_resize = active;
        self.resize_draw = trigger;
        true
    }

    pub fn take_resize_draw(&mut self) -> Option<DrawTrigger> {
        if self.configure_needed() {
            return None;
        }
        self.resize_draw.take()
    }

    pub fn invalidate_surface(&mut self, rebuild: bool) {
        self.presentation.invalidate(rebuild);
        self.gpu_wake = None;
        self.surface_info = None;
        if !self.live_resize {
            self.requested_extent = self.requested_size;
        }
        if rebuild {
            self.pacing.reset();
            self.resize_draw = None;
            if let Some(presentation) = self.os.presentation() {
                presentation.reset_surface_pacing();
            }
        }
        self.abandon_native_view_frame();
    }

    fn abandon_native_view_frame(&mut self) {
        self.pending_module_views.abandon();
    }

    pub fn set_suspended(&mut self, suspended: bool) {
        self.suspended = suspended;
        self.update_surface_activity();
        if suspended {
            self.invalidate_surface(true);
            self.set_frame_clock_activity(FrameClockActivity::Paused);
        }
        if let Some(scene) = self.os.scene() {
            scene.set_suspended(suspended);
        } else if suspended {
            self.os.text_input().focused(false);
        }
    }

    pub fn configure(
        &mut self,
        device: &Arc<NativeGpuContext>,
        generation: &Arc<DeviceGeneration>,
        runtime: &mut AppRuntime,
    ) -> Result<bool, String> {
        if !self.can_configure(Instant::now()) {
            return Ok(true);
        }
        let extent = self.requested_extent;
        if self.surface_info.is_none_or(|info| info.extent != extent) {
            if self.os.presentation().is_some_and(|presentation| !presentation.surface_will_reconfigure()) {
                self.redraw_at = Some(Instant::now() + Duration::from_millis(8));
                return Ok(false);
            }
            if self.presentation.rebuild() {
                self.replace_surface()?;
                self.install_world_reader(runtime);
            }
            let Some(color) = self.surface.configure(device, generation, extent, self.transparent)? else {
                self.redraw_at = Some(Instant::now() + Duration::from_millis(8));
                return Ok(false);
            };
            self.surface_info = Some(SurfaceInfo { color, extent });
        }
        self.presentation.configure(self.requested_size);
        self.redraw_at = None;
        Ok(true)
    }

    pub fn synchronize_native(&mut self, runtime: &mut AppRuntime, dispatcher: &ModuleDispatcher) {
        let mut changes = std::mem::take(&mut self.native_changes);
        runtime.with_host_engine_mut::<NativeEngine, _>(self.id, |_, engine| engine.take_native_changes(&mut changes));
        self.apply_native_changes(changes.drain(..), runtime, dispatcher);
        self.native_changes = changes;
    }

    fn apply_native_changes(
        &mut self,
        changes: impl Iterator<Item = NativeChange>,
        runtime: &mut AppRuntime,
        dispatcher: &ModuleDispatcher,
    ) {
        let surface = self.os.host_surface();
        for change in changes {
            match change {
                NativeChange::Place { placements } => {
                    for placement in placements {
                        if self.native_mounts.contains(placement.id) {
                            self.pending_module_views.insert(placement);
                        }
                    }
                }
                NativeChange::Destroy { id } => {
                    if let Some((view, placed)) = self.native_mounts.retire(id) {
                        self.pending_module_views.retire(id, view, placed);
                    }
                }
                NativeChange::Create { .. } | NativeChange::Update { .. } => {
                    if let Err(error) = self.native_mounts.apply_change(&change, surface, runtime.native_views_mut(), dispatcher) {
                        runtime.report_native_view_mount_error(&error);
                    }
                }
            }
        }
    }

    pub fn synchronize(&mut self, runtime: &WindowRuntime, frame: &NativeFrame) {
        self.synchronized = Some(frame.number);
        let Some(engine) = runtime.host_engine::<NativeEngine>() else { return };
        let scene = &engine.projection().scene;
        self.scene_has_tracks = !scene.tracks.is_empty();
        let has_cutout = scene.flags & octara_render::abi::SCENE_HAS_NATIVE_CUTOUT != 0;
        let transparent = transparent_background(&runtime.presentation().theme) || has_cutout || self.os.window_is_vibrant();
        if transparent != self.transparent {
            self.transparent = transparent;
            self.os.set_transparent(transparent);
            self.invalidate_surface(false);
        }
        self.synchronize_editor(runtime);
        self.synchronize_cursor(runtime);
        if let Some(scene) = self.os.scene() {
            scene.sync_back(runtime.back_target());
        }
        self.request_frame();
    }

    pub fn set_accessibility_active(&mut self, runtime: &WindowRuntime, active: bool) {
        if active == self.accessibility_active {
            return;
        }
        runtime.set_accessibility_active(AccessibilityConsumer::Platform, active);
        self.accessibility_active = active;
        if active {
            self.synchronize_accessibility(runtime);
        } else if let Some(accessibility) = self.os.accessibility() {
            accessibility.clear();
        }
    }

    fn synchronize_accessibility(&mut self, runtime: &WindowRuntime) {
        if self.accessibility_active
            && let Some(stamp) = self.presented.as_ref().map(FrameProgress::stamp)
            && let Some(engine) = runtime.host_engine::<NativeEngine>()
            && engine.latest().is_some_and(|frame| frame.number == stamp.native_rev && frame.epoch == stamp.epoch)
            && let Some(accessibility) = self.os.accessibility()
        {
            engine.coalesce_accessibility_for_submission(stamp);
            accessibility.synchronize(engine);
        }
    }

    pub fn synchronize_editor(&mut self, runtime: &WindowRuntime) {
        let frame = runtime.host_engine::<NativeEngine>().and_then(NativeEngine::latest);
        let editor = EditorSession::active(runtime.tree());
        let active = editor.as_ref().map(|session| {
            let editor = session.editor();
            let frame = frame.filter(|frame| frame.editor_stamp.is_some_and(|(id, _)| id == session.id()));
            ActiveEditorView {
                session: session.id(),
                document_rev: editor.document_rev(),
                value: editor.value(),
                selection: editor.selection(),
                composition: editor.composition(),
                editor,
                multiline: editor.multiline,
                secure: editor.is_secure(),
                caret: frame.and_then(|frame| frame.editor_caret),
                geometry: frame
                    .filter(|frame| frame.editor_stamp == Some((session.id(), editor.document_rev())))
                    .and_then(|frame| frame.editor_geometry.as_ref()),
            }
        });
        self.os.text_input().sync_text_input(active.as_ref());
    }

    pub fn synchronize_cursor(&mut self, runtime: &WindowRuntime) {
        let hit = self.pointer.and_then(|pos| runtime.hit_test(pos)).and_then(|target| target.hit.node());
        let cursor = resolve_cursor(runtime.tree(), hit);
        if cursor != self.cursor {
            self.os.set_cursor(cursor);
            self.cursor = cursor;
        }
    }

    pub fn take_retry(&mut self, now: Instant) -> bool {
        if self.redraw_at.is_some_and(|deadline| deadline <= now) {
            self.redraw_at = None;
            return true;
        }
        false
    }

    pub fn retire(&mut self) {
        self.set_suspended(true);
        self.os.close();
        for (_, cancel) in self.service_cleanup.drain() {
            cancel();
        }
        self.native_mounts.clear();
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.redraw_at
    }
}

impl Drop for HostWindow {
    fn drop(&mut self) {
        self.set_frame_clock_activity(FrameClockActivity::Paused);
        for (_, cancel) in self.service_cleanup.drain() {
            cancel();
        }
    }
}

fn acquisition_retry_deadline(
    acquisition: &DrawableAcquisition,
    now: Instant,
    externally_paced: bool,
    interval: Duration,
) -> Option<Instant> {
    match acquisition {
        DrawableAcquisition::RetryAfter(delay) => now.checked_add(*delay),
        DrawableAcquisition::Retry if !externally_paced => now.checked_add(interval),
        _ => None,
    }
}

pub(crate) fn transparent_background(theme: &Theme) -> bool {
    theme.get(ColorToken::Background).components[3] < 1.0
}

#[cfg(test)]
mod tests;
