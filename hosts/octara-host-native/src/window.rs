//! Per-window negotiation of surfaces, frame admission and native publication.

mod pacing;
mod render;
#[path = "os/surface_session.rs"]
mod surface;

use crate::os::{
    ActiveEditorView, DrawableAcquisition, FrameClockActivity, NativeDrawnFrame, NativeGpuBackend, NativeGpuDevice, NativeSurfaceLease,
    NativeSurfaceSession, OsWindow,
};
use crate::presentation::{PendingNativeViews, Presentation};
use octara::module::{ModuleDispatcher, NativeViewInstance, NativeViewMounts};
use octara::runtime::engine::AccessibilityConsumer;
use octara::runtime::{AppRuntime, WindowId, WindowRuntime};
use octara::tree::editor::EditorSession;
use octara::tree::resolve_cursor;
use octara_gpu::{FrameProgress, GpuTask, SurfaceSession};
use octara_model::geometry::{Point, Size, WindowViewport};
use octara_model::identity::TargetGuard;
use octara_model::input::{CursorStyle, DroppedFile, Modifiers};
use octara_model::native::NativeChange;
use octara_model::telemetry::FrameTelemetryTicket;
use octara_model::theme::{ColorToken, Theme};
use octara_model::window::WindowChrome;
use octara_pipeline::paint::SampleScratch;
use octara_pipeline::{NativeFrame, NativePublication};
use octara_render::OutputColor;
use std::time::{Duration, Instant};

struct PendingDraw {
    task: GpuTask<NativeDrawnFrame>,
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
    Wake(Instant),
    Display(DisplayPulse),
    Lead { target: Instant, received_at: Instant },
}

impl DrawTrigger {
    pub fn target(self) -> Instant {
        match self {
            Self::Redraw(target) | Self::ResizeEnd(target) | Self::Wake(target) | Self::Lead { target, .. } => target,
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
    module_dispatcher: Option<ModuleDispatcher>,
    // Drop the surface before releasing the native handles it borrows.
    surface: NativeSurfaceSession,
    pub os: Box<dyn OsWindow>,
    accessibility_active: bool,
    pub publication: NativePublication,
    pub synchronized: Option<u64>,
    pub presented: Option<FrameProgress>,
    pub pointer: Option<Point>,
    pub pointer_modifiers: Modifiers,
    pub file_drop: Option<FileDrop>,
    pub chrome: WindowChrome,
    pub initial_fullscreen: bool,
    pub service_cleanup: std::collections::HashMap<octara_model::ask::ServiceId, crate::os::ServiceCleanup>,
    presentation: Presentation,
    surface_info: Option<SurfaceInfo>,
    requested_size: [u32; 2],
    requested_extent: [u32; 2],
    pending_resize: bool,
    live_resize: bool,
    resize_draw: Option<DrawTrigger>,
    transparent: bool,
    #[cfg(all(any(target_os = "macos", target_os = "ios"), not(feature = "wgpu")))]
    color_space: octara_model::window::WindowColorSpace,
    draw: Option<PendingDraw>,
    sample_scratch: SampleScratch,
    pacing: pacing::Pacing,
    clock_activity: FrameClockActivity,
    continuous_input: bool,
    scroll_draw: Option<(Instant, DisplayPulse)>,
    cursor: CursorStyle,
    redraw_at: Option<Instant>,
    suspended: bool,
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

    pub fn can_configure(&self, now: Instant) -> bool {
        self.draw.is_none() && self.configure_needed() && self.redraw_at.is_none_or(|deadline| deadline <= now)
    }

    pub fn needs_unpaced_frame(&mut self, now: Instant) -> bool {
        !self.externally_paced()
            && self.draw.is_none()
            && self.pacing.can_submit()
            && self.redraw_at.is_none_or(|deadline| deadline <= now)
            && self.publication.latest().is_some_and(|frame| !self.presentation.presented_revision(frame.number))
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
        let lead = self.clock_activity == FrameClockActivity::Idle
            && self.draw.is_none()
            && !self.pending_resize
            && !self.suspended
            && !self.configure_needed();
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
        self.draw.is_none() && !self.externally_paced()
    }

    pub fn scroll_horizon(&self) -> Option<Duration> {
        let horizon = self.publication.latest()?.scene.as_ref()?.scroll_horizon()?;
        let duration = Duration::try_from_secs_f64(horizon).ok()?;
        Some(if duration.as_secs_f64() < horizon { duration.saturating_add(Duration::from_nanos(1)) } else { duration })
    }

    pub fn defer_scroll_draw(&mut self, at: Instant, pulse: DisplayPulse) {
        self.scroll_draw = Some((at, pulse));
    }

    pub fn take_scroll_draw(&mut self, now: Instant, newer_display_tick: bool) -> Option<DisplayPulse> {
        if newer_display_tick {
            self.scroll_draw = None;
        }
        self.scroll_draw.take_if(|(at, _)| *at <= now).map(|(_, pulse)| pulse)
    }

    pub fn end_input_tick(&mut self, dispatched_input: bool) {
        // A quiet tick marks the end of the burst. GPU completion can arrive
        // between packets and must keep the active cadence through that gap.
        self.continuous_input = dispatched_input;
    }

    pub fn idle_frame_clock_if_clean(&mut self) {
        if self.draw.is_none()
            && !self.suspended
            && !self.continuous_input
            && !self.pending_resize
            && !self.live_resize
            && !self.configure_needed()
            && self.publication.latest().is_none_or(|frame| {
                self.presentation.presented_revision(frame.number)
                    && frame.scene.as_ref().is_none_or(|scene| !scene.continuously_animated(frame.sampled_at.as_secs_f64()))
            })
        {
            self.set_frame_clock_activity(FrameClockActivity::Idle);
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

    pub(super) fn frame_backpressure(&self) -> octara_model::frame_pacing::FrameBackpressure {
        self.pacing.backpressure()
    }

    pub fn resize_pending(&self) -> bool {
        self.pending_resize || self.os.physical_size() != self.requested_size
    }

    /// Coalesce drag updates at the display clock and publish the final size as soon as possible.
    pub fn resize_for_frame(&mut self, display_target: Option<DisplayPulse>) -> bool {
        if !self.pending_resize || self.suspended || self.draw.is_some() {
            return false;
        }
        let active = self.os.in_live_resize();
        let ending = self.live_resize && !active;
        let immediate = (active || ending) && self.os.presentation().is_some_and(|presentation| presentation.supports_immediate_present());
        let trigger = if ending {
            Some(DrawTrigger::ResizeEnd(Instant::now()))
        } else if immediate {
            Some(DrawTrigger::Wake(Instant::now()))
        } else {
            display_target.map(DrawTrigger::Display)
        };
        if trigger.is_none() && self.externally_paced() {
            return false;
        }
        self.pending_resize = false;
        let size = self.os.physical_size();
        if size != self.requested_size || active != self.live_resize {
            self.publication.invalidate_geometry();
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
        self.surface_info = None;
        if !self.live_resize {
            self.requested_extent = self.requested_size;
        }
        // The worker retains any target until abandoned job cleanup. Reconfiguration waits on the drain barrier.
        self.draw = None;
        if rebuild {
            self.pacing.reset();
            self.resize_draw = None;
            self.scroll_draw = None;
        }
        self.abandon_native_view_frame();
    }

    fn abandon_native_view_frame(&mut self) {
        self.pending_module_views.abandon();
        if let Some(presentation) = self.os.presentation() {
            presentation.abandon_native_view_frame();
        }
    }

    pub fn set_suspended(&mut self, suspended: bool) {
        self.suspended = suspended;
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

    pub fn configures_without_drain(&self) -> bool {
        self.surface.supports_configure_without_drain() || self.surface_info.is_some_and(|info| info.extent == self.requested_extent)
    }

    pub fn configure(
        &mut self,
        backend: &NativeGpuBackend,
        device: &NativeGpuDevice,
        lease: Option<&NativeSurfaceLease>,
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
                self.replace_surface(backend)?;
            }
            let color = match lease {
                Some(lease) => self.surface.configure(device, lease, extent, self.transparent)?,
                None => self
                    .surface
                    .configure_without_drain(device, extent, self.transparent)
                    .ok_or("the GPU surface needs a configuration lease")??,
            };
            self.surface_info = Some(SurfaceInfo { color, extent });
        }
        self.presentation.configure(self.requested_size);
        self.redraw_at = None;
        Ok(true)
    }

    pub fn synchronize_native(&mut self, runtime: &mut AppRuntime, dispatcher: &ModuleDispatcher) {
        self.module_dispatcher.get_or_insert_with(|| dispatcher.clone());
        let changes = self.publication.take_native_changes();
        if !changes.is_empty() {
            self.apply_native_changes(changes, runtime, dispatcher);
        }
        if let Some(frame) = self.publication.latest() {
            for (id, hidden) in self.native_mounts.snapshot_visibility_changes(|id| frame.contains_native_snapshot(id)) {
                self.pending_module_views.set_snapshot_visibility(id, hidden);
                if hidden {
                    self.publication.retain_native_snapshot(id);
                }
            }
        }
        self.capture_native_airspace();
    }

    fn apply_native_changes(&mut self, changes: Vec<NativeChange>, runtime: &mut AppRuntime, dispatcher: &ModuleDispatcher) {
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
                    self.publication.forget_native_snapshot(id);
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

    fn capture_native_airspace(&mut self) {
        if !self.suspended
            && let Some(dispatcher) = &self.module_dispatcher
        {
            self.publication.capture_native_airspace(&mut self.native_mounts, dispatcher);
        }
    }

    pub fn synchronize(&mut self, runtime: &WindowRuntime, frame: &NativeFrame) {
        self.synchronized = Some(frame.number);
        let transparent =
            transparent_background(&runtime.presentation().theme) || self.native_mounts.has_underlay() || self.os.window_is_vibrant();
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
        self.synchronize_accessibility();
        self.request_frame();
    }

    pub fn set_accessibility_active(&mut self, runtime: &WindowRuntime, active: bool) {
        if active == self.accessibility_active {
            return;
        }
        runtime.set_accessibility_active(AccessibilityConsumer::Platform, active);
        self.accessibility_active = active;
        if active {
            self.synchronize_accessibility();
        } else if let Some(accessibility) = self.os.accessibility() {
            accessibility.clear();
        }
    }

    fn synchronize_accessibility(&mut self) {
        if self.accessibility_active
            && let Some(accessibility) = self.os.accessibility()
        {
            accessibility.synchronize(&self.publication);
        }
    }

    pub fn synchronize_editor(&mut self, runtime: &WindowRuntime) {
        let frame = self.publication.latest();
        let editor = EditorSession::active(runtime.tree());
        let active = editor.as_ref().map(|session| {
            let editor = session.editor();
            let frame = frame.as_ref().filter(|frame| frame.editor_stamp.is_some_and(|(id, _)| id == session.id()));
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
        self.redraw_at.into_iter().chain(self.scroll_draw.map(|(at, _)| at)).min()
    }
}

impl Drop for HostWindow {
    fn drop(&mut self) {
        self.draw = None;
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
    (!externally_paced && matches!(acquisition, DrawableAcquisition::Retry)).then(|| now + interval)
}

pub(crate) fn transparent_background(theme: &Theme) -> bool {
    theme.get(ColorToken::Background).components[3] < 1.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use octara_model::identity::TreeId;
    use octara_model::theme::{Color, Theme};

    #[test]
    fn overlapping_scroll_and_hover_keep_presenting_at_the_display_cadence() {
        let size = [160, 120];
        let tree = TreeId::new([1, 2], 3);
        for hz in [60, 120, 144] {
            let mut presentation = Presentation::default();
            presentation.configure(size);
            let start = Instant::now();
            let interval = Duration::from_secs(1) / hz;
            let mut latest = 1;
            for tick in 0..hz {
                let sample = interval * tick;
                assert!(presentation.needs_draw(latest, sample));
                let stamp = presentation.stamp(tree, 1, latest, sample);
                // Both inputs publish while this tick's GPU work is still in flight.
                let scroll = latest + 1;
                latest = scroll + 1; // Hover
                assert!(presentation.accepts(stamp, tree, 1));
                presentation.did_present(stamp);
                assert!(presentation.presented_revision(stamp.native_rev));
                assert!(!presentation.presented_revision(latest));

                let between_ticks = start + sample + interval / 2;
                assert_eq!(acquisition_retry_deadline(&DrawableAcquisition::WaitingForClock, between_ticks, true, interval), None);
                assert_eq!(acquisition_retry_deadline(&DrawableAcquisition::Retry, between_ticks, true, interval), None);
            }
            let final_frame = presentation.stamp(tree, 1, latest, interval * hz);
            assert!(presentation.accepts(final_frame, tree, 1));
            assert_eq!(final_frame.frame, u64::from(hz) + 1);
        }
    }

    #[test]
    fn only_unpaced_drawable_retry_sets_a_deadline() {
        let now = Instant::now();
        let interval = Duration::from_secs(1) / 144;
        assert_eq!(acquisition_retry_deadline(&DrawableAcquisition::Retry, now, false, interval), Some(now + interval));
        assert_eq!(acquisition_retry_deadline(&DrawableAcquisition::WaitingForClock, now, false, interval), None);
    }

    #[test]
    fn transparent_background_is_opt_in() {
        assert!(!transparent_background(&Theme::default()));
        for alpha in [0, 128] {
            let background = Color::from_rgba8(10, 20, 30, alpha);
            assert!(transparent_background(&Theme::default().color(ColorToken::Background, background)));
        }
    }
}
