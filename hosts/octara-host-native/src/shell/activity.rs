use super::{Shell, ShellFrames, frame_input, trace};
#[cfg(target_os = "linux")]
use crate::os;
use crate::os::{LoopState, OsHost, PlatformEvent, PointerPhase};
use crate::window::{DisplayPulse, DrawTrigger, HostWindow};
use octara::module::HostLifecycleEvent;
use octara::runtime::{Input, WindowId};
use octara_core::model::input::{HostReply, InteractionEvent, Modifiers};
use octara_core::model::system::{SystemEvent, UrlPayload, UrlSource};
use octara_render::device::DeviceNotice;
use std::path::PathBuf;
use std::time::Instant;

impl Shell {
    fn run_ready(&mut self, os: &mut dyn OsHost, display_tick: Option<(WindowId, DisplayPulse)>) -> Result<(), String> {
        self.advance_runtime_clock().map_err(|error| error.to_string())?;
        self.run_ready_after_clock(os, display_tick)
    }

    pub(super) fn run_ready_after_clock(
        &mut self,
        os: &mut dyn OsHost,
        display_tick: Option<(WindowId, DisplayPulse)>,
    ) -> Result<(), String> {
        self.drain_commands(os)?;
        self.poll_frames();
        if self.flush_unpaced_input(None)? {
            self.drain_commands(os)?;
        }
        let resized: Vec<_> = self
            .windows
            .iter_mut()
            .filter_map(|(&id, host)| {
                let target = display_tick.filter(|(window, _)| *window == id).map(|(_, target)| target);
                host.resize_for_frame(target).then_some(id)
            })
            .collect();
        if !resized.is_empty() {
            for id in resized {
                self.refresh_viewport(id)?;
            }
            self.drain_commands(os)?;
        }
        self.configure_surfaces(Instant::now())?;
        let resize_draws: Vec<_> = self
            .windows
            .values_mut()
            .filter_map(|host| {
                let trigger = host.take_resize_draw()?;
                (!display_tick.is_some_and(|(window, _)| window == host.id)).then_some((host.id, trigger))
            })
            .collect();
        if !resize_draws.is_empty() {
            for (window, trigger) in resize_draws {
                self.tick_window(window, trigger)?;
            }
            self.poll_frames();
        }
        self.capture(os)?;
        let now = Instant::now();
        if self.hook_deadline.is_none_or(|deadline| deadline <= now)
            && let Some(hook) = self.hook.as_mut()
        {
            let frames = ShellFrames { windows: &self.windows };
            let delay = hook.tick(&mut self.app, &frames).map_err(|error| error.to_string())?;
            self.hook_deadline = delay.and_then(|delay| hook_wake_deadline(self.started, now, delay, hook.timer_slack_ms()));
            self.drain_commands(os)?;
        }
        for host in self.windows.values_mut() {
            if host.wake_motion(now)
                || host.take_retry(now)
                || host.can_request_cadence(now) && self.app.runtime().needs_display_frame(host.id)
            {
                host.request_frame();
            }
        }
        // Admit a settled revision when no redraw notification is necessary.
        let ready: Vec<_> = self
            .windows
            .iter_mut()
            .filter_map(|(&id, host)| host.needs_unpaced_frame(now).then_some((id, DrawTrigger::Redraw(now))))
            .collect();
        if !ready.is_empty() {
            for (id, trigger) in ready {
                self.tick_window(id, trigger)?;
            }
            self.poll_frames();
        }
        Ok(())
    }

    fn schedule(&self) -> LoopState {
        let limit = self.config.exit_after_frames.is_some_and(|count| self.frames >= count);
        if self.terminating
            || self.definition.is_none() && self.windows.is_empty() && self.app.runtime().windows().next().is_none()
            || limit && (self.config.capture.is_none() || self.capture_finished) && self.first_frame.is_none()
            || self.hook.as_ref().is_some_and(|hook| hook.shutdown_requested())
        {
            return LoopState { exit: true, deadline: None };
        }
        let runtime_deadline =
            (!self.config.manual_clock).then(|| self.app.runtime().next_deadline()).flatten().and_then(|at| self.started.checked_add(at));
        let capture_deadline = if self.capture_finished || self.capture_stage.is_some() {
            None
        } else {
            self.config
                .capture
                .as_ref()
                .map(|capture| (self.started + capture.after).max(Instant::now() + self.app.runtime().frame_interval()))
        };
        let deadline = runtime_deadline
            .into_iter()
            .chain(capture_deadline)
            .chain(self.hook_deadline)
            .chain(self.windows.values().filter_map(HostWindow::deadline))
            .min();
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        let deadline = deadline
            .into_iter()
            .chain(
                self.device_generation
                    .as_ref()
                    .filter(|generation| generation.pending_submissions() != 0)
                    .map(|_| Instant::now() + std::time::Duration::from_millis(1)),
            )
            .min();
        #[cfg(target_os = "linux")]
        let deadline = deadline.into_iter().chain(self.memory_monitor.as_ref().map(os::memory_pressure::Monitor::deadline)).min();
        LoopState { exit: false, deadline }
    }

    pub(super) fn refresh_platform_accessibility(&mut self, os: &dyn OsHost) {
        let Some(active) = os.platform_accessibility_active() else { return };
        let runtime = self.app.runtime();
        for host in self.windows.values_mut() {
            if let Some(window) = runtime.window(host.id) {
                host.set_accessibility_active(window, active);
            }
        }
    }

    fn launch_definition(&mut self, os: &mut dyn OsHost) -> Result<(), String> {
        if !os.is_ready() {
            return Ok(());
        }
        if let Some(definition) = self.definition.take() {
            self.refresh_system_preferences(os)?;
            let files = self.launch_items(os)?;
            definition.mount(&mut self.app, |_| {}).map_err(|error| error.to_string())?;
            #[cfg(debug_assertions)]
            if let Some(hook) = super::tracing::active_hook(&mut self.hook) {
                hook.trace_mounted(&mut self.app);
            }
            self.dispatch_lifecycle(HostLifecycleEvent::AppLaunched { files })?;
            for event in std::mem::take(&mut self.pending_lifecycle) {
                self.dispatch_lifecycle(event)?;
            }
        }
        Ok(())
    }

    fn launch_items(&mut self, os: &mut dyn OsHost) -> Result<Vec<PathBuf>, String> {
        let (urls, files) = os.take_launch_items();
        for url in urls.into_iter().filter_map(|url| UrlPayload::new(url, UrlSource::ApplicationLaunch)) {
            self.dispatch_system(None, SystemEvent::OpenUrl(url))?;
        }
        #[cfg(target_os = "linux")]
        let files = {
            let mut files = files;
            let opened = std::mem::take(&mut self.linux_launch.opened);
            for url in opened.urls {
                self.dispatch_system(None, SystemEvent::OpenUrl(url))?;
            }
            files.extend(opened.files);
            files
        };
        Ok(files)
    }

    fn dispatch_system(&mut self, window: Option<WindowId>, event: SystemEvent) -> Result<bool, String> {
        let pressure = match &event {
            SystemEvent::MemoryPressure(pressure) => Some(*pressure),
            _ => None,
        };
        let result = self.dispatch_runtime_system(window, event).map(|receipt| receipt.handled).map_err(|error| error.to_string());
        if let Some(pressure) = pressure {
            if pressure == octara_core::model::memory::MemoryPressure::Critical {
                for host in self.windows.values_mut() {
                    host.retain_prepared(None);
                }
            }
            if let Some(device) = &self.device {
                device.frame_assets(self.generation);
                device.set_memory_pressure(pressure);
            }
            for host in self.windows.values_mut() {
                host.set_gpu_memory_pressure(pressure);
            }
        }
        result
    }

    #[cfg(target_os = "linux")]
    fn activate_linux(&mut self) -> Result<(), String> {
        let Some(instance) = self.linux_launch.instance.as_ref() else { return Ok(()) };
        for request in instance.take() {
            let preferred =
                self.windows.iter().find(|(_, host)| host.os.is_focused()).or_else(|| self.windows.first_key_value()).map(|(&id, _)| id);
            if let Some(host) = preferred.and_then(|window| self.windows.get_mut(&window)) {
                host.os.activate(request.token.as_deref());
            }
            for url in request.opened.urls {
                self.dispatch_system(preferred, SystemEvent::OpenUrl(url))?;
            }
            if !request.opened.files.is_empty() {
                self.lifecycle(HostLifecycleEvent::OpenFiles(request.opened.files))?;
            }
        }
        Ok(())
    }

    pub(super) fn lifecycle(&mut self, event: HostLifecycleEvent) -> Result<(), String> {
        let active = match &event {
            HostLifecycleEvent::AppForeground => Some(true),
            HostLifecycleEvent::AppBackground => Some(false),
            _ => None,
        };
        if let Some(active) = active
            && self.foreground.replace(active) == Some(active)
        {
            return Ok(());
        }
        if let Some(active) = active {
            for host in self.windows.values_mut() {
                host.set_application_active(active);
            }
        }
        if self.definition.is_some() {
            self.pending_lifecycle.push(event);
            return Ok(());
        }
        self.dispatch_lifecycle(event)
    }

    fn dispatch_lifecycle(&mut self, event: HostLifecycleEvent) -> Result<(), String> {
        self.dispatch_runtime_lifecycle(event).map_err(|error| error.to_string())?;
        Ok(())
    }

    fn resume(&mut self, os: &mut dyn OsHost) -> Result<(), String> {
        self.launch_definition(os)?;
        for host in self.windows.values_mut() {
            host.set_suspended(false);
        }
        self.refresh_platform_accessibility(os);
        if os.application_active().unwrap_or(true) {
            self.lifecycle(HostLifecycleEvent::AppForeground)?;
        }
        self.run_ready(os, None)
    }

    pub(super) fn ready_for_physical_event(&self, window: WindowId, now: std::time::Duration) -> bool {
        self.definition.is_none()
            && self.first_frame.is_none()
            && !self.terminating
            && !self.config.manual_clock
            && self.hook.is_none()
            && (self.config.capture.is_none() || self.capture_finished)
            && !self.focus_changed
            && self.pending_lifecycle.is_empty()
            && self.pending_windows.is_empty()
            && self.frame_input.window.is_none()
            && self.device_generation.as_ref().is_some_and(|device| !device.is_lost())
            && self.windows.get(&window).is_some_and(|host| host.presented.is_some())
            && self.windows.values().all(HostWindow::settled_for_physical_event)
            && !self.app.runtime().needs_display_frame(window)
            && !self.app.runtime().has_host_work_at(now)
    }

    pub(super) fn platform_event(&mut self, os: &mut dyn OsHost, event: PlatformEvent) -> Result<bool, String> {
        self.physical_event = false;
        let buffered = match event {
            PlatformEvent::CursorMoved { window, .. } | PlatformEvent::Pointer { window, phase: PointerPhase::Moved, .. } => Some(window),
            PlatformEvent::Interaction { window, event, .. } if frame_input::continuous(event) => Some(window),
            _ => None,
        };
        let out_of_band = matches!(
            event,
            PlatformEvent::GlyphOutlinesReady { .. }
                | PlatformEvent::FrameClockTick { .. }
                | PlatformEvent::Frame { .. }
                | PlatformEvent::UserWake
                | PlatformEvent::WindowRedrawRequested(_)
                | PlatformEvent::WindowScanout { .. }
                | PlatformEvent::Device { .. }
        );
        if self.frame_input.window.is_some_and(|window| Some(window) != buffered) && !out_of_band {
            self.flush_frame_input(None)?;
        }

        match event {
            PlatformEvent::Launched | PlatformEvent::Resumed => self.resume(os)?,
            PlatformEvent::PlatformReady => {
                self.launch_definition(os)?;
                self.run_ready(os, None)?;
            }
            PlatformEvent::Suspended => {
                for host in self.windows.values_mut() {
                    host.set_suspended(true);
                }
                if os.application_active().is_none() {
                    self.lifecycle(HostLifecycleEvent::AppBackground)?;
                }
            }
            PlatformEvent::WillTerminate => self.terminating = true,
            PlatformEvent::Lifecycle(event) => self.lifecycle(event)?,
            PlatformEvent::System(event) => return self.dispatch_system(None, event),
            #[cfg(target_os = "linux")]
            PlatformEvent::InstanceActivation => self.activate_linux()?,
            PlatformEvent::WindowCloseRequested(window) => return self.dispatch(window, Input::Host(HostReply::CloseRequested)),
            PlatformEvent::WindowDestroyed(window) => {
                if self.app.runtime().window(window).is_some() {
                    self.close_runtime_window(window).map_err(|error| error.to_string())?;
                }
            }
            PlatformEvent::WindowResized(window) => {
                if let Some(host) = self.windows.get_mut(&window) {
                    host.mark_resize();
                }
            }
            PlatformEvent::WindowMoved(window) | PlatformEvent::RefreshViewport { window } => {
                if let Some(host) = self.windows.get_mut(&window).filter(|host| host.resize_pending()) {
                    host.mark_resize();
                } else {
                    self.refresh_viewport(window)?;
                }
            }
            PlatformEvent::WindowRedrawRequested(window) => {
                if self.flush_unpaced_input(Some(window))? {
                    self.run_ready_after_clock(os, None)?;
                }
                self.tick_window(window, DrawTrigger::Redraw(Instant::now()))?;
                self.poll_frames();
            }
            #[cfg(target_os = "macos")]
            PlatformEvent::WindowVisibility { window, visible } => {
                if let Some(host) = self.windows.get_mut(&window) {
                    host.set_native_visible(visible);
                }
            }
            PlatformEvent::WindowFocused { window, active } => {
                self.focus_changed |= os.follows_window_focus();
                if let Some(host) = self.windows.get_mut(&window) {
                    host.os.text_input().focused(active);
                }
                return self.dispatch(window, Input::Interaction(InteractionEvent::WindowActive(active)));
            }
            PlatformEvent::CursorMoved { window, position, modifiers, timestamp } => {
                return self.cursor(os, window, Some(position), modifiers, timestamp);
            }
            PlatformEvent::CursorLeft(window) => return self.cursor(os, window, None, Modifiers::empty(), None),
            PlatformEvent::Pointer { window, phase, position, id, kind, button, modifiers, timestamp } => {
                return self.pointer(os, window, phase, (position, timestamp), (id, kind, button), modifiers);
            }
            PlatformEvent::Key { window, event } => return self.text_key(window, event),
            PlatformEvent::Editor { window, event } => return self.dispatch(window, Input::Editor(event)),
            PlatformEvent::Interaction { window, event, timestamp } => return self.interaction(os, window, event, timestamp),
            PlatformEvent::FileDrop { window, phase, position, paths } => return self.file_drop(window, phase, position, paths),
            PlatformEvent::HostReply { window, reply } => {
                if matches!(&reply, HostReply::MenuCommand { chord: Some(_), .. }) {
                    self.drain_text_input(window)?;
                }
                return self.dispatch(window, Input::Host(reply));
            }
            PlatformEvent::Frame { window, target } => {
                self.tick_window(window, DrawTrigger::Redraw(target))?;
                self.poll_frames();
            }
            PlatformEvent::WindowScanout { window, stamp, timestamp_ns } => {
                if let Some(host) = self.windows.get_mut(&window) {
                    host.poll_gpu_completion();
                    host.record_scanout(stamp, timestamp_ns);
                    if timestamp_ns.is_none() && host.presented.as_ref().is_some_and(|progress| progress.stamp() == stamp) {
                        host.request_frame();
                    } else {
                        host.idle_frame_clock_if_clean();
                    }
                }
            }
            PlatformEvent::FrameClockTick { window, tick } => {
                let pulse = DisplayPulse { target: tick.target, received_at: Instant::now(), interval: tick.interval };
                if self.config.trace_frame_clock {
                    trace::display_tick(window, pulse, self.started);
                }
                let time = tick.target.saturating_duration_since(self.started);
                let physical = self.ready_for_physical_event(window, time);
                self.display_frame(window, time, tick.interval);
                let flushed_input = self.frame_input.window == Some(window) && self.flush_frame_input(Some(pulse.target))?.is_some();
                if physical {
                    self.poll_frames();
                    self.physical_event = true;
                } else if flushed_input {
                    self.run_ready_after_clock(os, Some((window, pulse)))?;
                } else {
                    self.run_ready(os, Some((window, pulse)))?;
                }
                self.tick_window(window, DrawTrigger::Display(pulse))?;
                self.poll_frames();
                if let Some(host) = self.windows.get_mut(&window) {
                    host.end_input_tick(flushed_input);
                    if !self.app.runtime().needs_display_frame(window) {
                        host.idle_frame_clock_if_clean();
                    }
                    if let Some(presentation) = host.os.presentation() {
                        presentation.end_frame_tick();
                    }
                }
            }
            PlatformEvent::RefreshSystemPreferences => self.refresh_system_preferences(os)?,
            PlatformEvent::SystemPreferencesChanged { color_scheme, reduced_motion, text_scale, high_contrast } => {
                let mut next = self.app.runtime().system_preferences();
                next.color_scheme = color_scheme.unwrap_or(next.color_scheme);
                next.reduced_motion = reduced_motion.unwrap_or(next.reduced_motion);
                next.text_scale = text_scale.unwrap_or(next.text_scale);
                next.high_contrast = high_contrast.unwrap_or(next.high_contrast);
                self.apply_system_preferences(next)?;
            }
            PlatformEvent::AccessibilityEnabledChanged { window, enabled } => {
                if let (Some(host), Some(runtime)) = (self.windows.get_mut(&window), self.app.runtime().window(window)) {
                    host.set_accessibility_active(runtime, enabled);
                }
            }
            PlatformEvent::AccessKitAction { window, request } => {
                if let Some(runtime) = self.app.runtime().window(window)
                    && let Some(engine) = runtime.host_engine::<octara_pipeline::NativeEngine>()
                    && let Some(reply) = engine.accessibility_host_action(runtime.tree(), request)
                {
                    return self.dispatch(window, Input::Host(reply));
                }
            }
            PlatformEvent::PlatformAccessibilityAction { window, target, action } => {
                if let Some(host) = self.windows.get_mut(&window)
                    && let Some(accessibility) = host.os.accessibility()
                    && let Some(engine) = self.app.runtime().window(window).and_then(|w| w.host_engine::<octara_pipeline::NativeEngine>())
                    && accessibility.accepts_action(engine, target, &action)
                {
                    return self.dispatch(window, Input::Host(HostReply::AccessibilityAction { target, action }));
                }
            }
            PlatformEvent::Device { generation, notice: DeviceNotice::FrameCompleted } if generation == self.generation => {
                for host in self.windows.values_mut() {
                    host.resume_gpu_wait(generation);
                }
            }
            PlatformEvent::Device { generation, notice: DeviceNotice::Failed(error) } if generation == self.generation => {
                return Err(error);
            }
            PlatformEvent::GlyphOutlinesReady { window, device_generation, surface_generation, request_seq } => {
                if device_generation == self.generation
                    && let Some(host) = self.windows.get_mut(&window)
                {
                    host.outlines_ready(crate::window::WakeRegistration { window, device_generation, surface_generation, request_seq });
                }
            }
            PlatformEvent::UserWake | PlatformEvent::Device { .. } => {}
        }
        Ok(false)
    }

    pub(super) fn idle(&mut self, os: &mut dyn OsHost) -> Result<LoopState, String> {
        self.flush_file_drops()?;
        if std::mem::take(&mut self.focus_changed) {
            let active = self.windows.values().any(|host| host.os.is_focused());
            self.lifecycle(if active { HostLifecycleEvent::AppForeground } else { HostLifecycleEvent::AppBackground })?;
        }
        if !self.terminating {
            #[cfg(target_os = "linux")]
            if let Some(pressure) = self.memory_monitor.as_mut().and_then(|monitor| monitor.poll(Instant::now())) {
                self.dispatch_system(None, SystemEvent::MemoryPressure(pressure))?;
            }
            if !std::mem::take(&mut self.physical_event) || self.app.runtime().has_host_work_at(self.started.elapsed()) {
                self.run_ready(os, None)?;
            }
        }
        Ok(self.schedule())
    }

    pub(super) fn shutdown(&mut self) -> Result<(), String> {
        let mut error = None;
        if self.definition.is_none() {
            error = self.dispatch_lifecycle(HostLifecycleEvent::WillTerminate).err();
        }
        let windows: Vec<_> = self.windows.keys().copied().collect();
        for id in windows {
            if let Err(detach_error) = self.detach_window(id) {
                error.get_or_insert(detach_error);
            }
        }
        self.app.shutdown();
        self.stop_rendering();
        error.map_or(Ok(()), Err)
    }
}

fn hook_wake_deadline(started: Instant, now: Instant, delay: std::time::Duration, slack_ms: u64) -> Option<Instant> {
    if delay.is_zero() || slack_ms == 0 {
        return now.checked_add(delay);
    }
    let deadline = now.duration_since(started).checked_add(delay)?;
    started.checked_add(octara::runtime::task::coalesced_deadline(deadline, slack_ms))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn idle_hook_wakes_align_with_runtime_timers_when_opted_in() {
        let start = Instant::now();
        let now = start + Duration::from_millis(3);
        assert_eq!(hook_wake_deadline(start, now, Duration::from_millis(14), 7), Some(start + Duration::from_millis(24)));
        assert_eq!(hook_wake_deadline(start, now, Duration::from_millis(14), 0), Some(start + Duration::from_millis(17)));
        assert_eq!(hook_wake_deadline(start, now, Duration::ZERO, 7), Some(now));
    }
}
