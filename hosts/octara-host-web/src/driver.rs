//! Runs the browser window cycle, display ticks, and lifecycle.

use super::*;

impl Driver {
    pub(super) fn viewport(&self) -> WindowViewport {
        let keyboard_inset = self
            .browser
            .visual_viewport()
            .and_then(|viewport| {
                let inner_height = self.browser.inner_height().ok()?.as_f64()?;
                let inset = (inner_height - viewport.height() - viewport.offset_top()) as f32;
                inset.is_finite().then_some(inset.max(0.0))
            })
            .unwrap_or_default();
        WindowViewport {
            size: Size::new(self.mount.client_width() as f32, self.mount.client_height() as f32),
            scale: self.browser.device_pixel_ratio() as f32,
            safe_area: None,
            keyboard_inset,
            ..Default::default()
        }
    }

    pub(super) fn elapsed(&self) -> Duration {
        self.elapsed_at(self.clock.now())
    }

    fn elapsed_at(&self, timestamp: f64) -> Duration {
        Duration::from_secs_f64((timestamp - self.clock_start).max(0.0) / 1000.0)
    }

    pub(super) fn set_visibility(&self, app: &mut App, visible: bool) -> Result<(), AppError> {
        if self.visible.replace(Some(visible)) != Some(visible) {
            use octara::{MemoryPressure, SystemEvent};
            let pressure = if visible { MemoryPressure::Normal } else { MemoryPressure::Critical };
            if app.runtime().memory_pressure() != pressure {
                app.dispatch_system(None, SystemEvent::MemoryPressure(pressure))?;
                #[cfg(feature = "webgpu")]
                if let Some(gpu) = self.gpu.upgrade() {
                    gpu.set_memory_pressure(pressure);
                }
            }
            let event = if visible { HostLifecycleEvent::AppForeground } else { HostLifecycleEvent::AppBackground };
            app.runtime_mut().dispatch_lifecycle(event)?;
        }
        Ok(())
    }

    pub(super) fn report_visibility(&self, visible: bool) {
        if self.visible.get() != Some(visible)
            && let Err(error) = self.cycle(|app, _| self.set_visibility(app, visible))
        {
            self.report_error(error);
        }
    }

    pub(super) fn check_page_close(&self) -> Result<bool, AppError> {
        let id = self.window.get().ok_or(AppError::AppFailed)?;
        let mut slot = self.app.try_borrow_mut().map_err(|_| AppError::AppFailed)?;
        let app = slot.as_mut().ok_or(AppError::AppFailed)?;
        let decision = app.runtime_mut().check_window_close(id);
        drop(slot);
        // Deliver effects on a regular frame if the page stays open.
        self.schedule_frame();
        decision
    }

    pub(super) fn watch_page_close(&self, watching: bool) {
        if let Err(error) = self.page.watch_close(watching) {
            web_sys::console::error_1(&error);
        }
    }

    pub(super) fn cycle<R>(&self, action: impl FnOnce(&mut App, WindowId) -> Result<R, AppError>) -> Result<R, AppError> {
        self.cycle_with_drag(None, action)
    }

    pub(super) fn cycle_with_drag<R>(
        &self,
        drag: Option<&drag_out::DragTransfer>,
        action: impl FnOnce(&mut App, WindowId) -> Result<R, AppError>,
    ) -> Result<R, AppError> {
        if self.stopped.get() {
            return Err(AppError::AppFailed);
        }
        let mut slot = self.app.try_borrow_mut().map_err(|_| AppError::AppFailed)?;
        let app = slot.as_mut().ok_or(AppError::AppFailed)?;
        let id = self.window.get().ok_or(AppError::AppFailed)?;
        let result = (|| {
            let viewport = self.viewport();
            let window = app.runtime().window(id).ok_or(AppError::UnknownWindow(id))?;
            let current = window.window_geometry();
            let current_viewport = window.options().viewport.clone();
            let geometry = WindowGeometry {
                size: viewport.size,
                scale: viewport.scale,
                fullscreen: self.document.fullscreen_element().is_some(),
                ..Default::default()
            };
            if self.refresh.replace(false) {
                app.runtime_mut().invalidate_projection(id)?;
            }
            if geometry != current {
                app.dispatch(id, Input::Host(HostReply::GeometryChanged(geometry)))?;
            }
            if viewport != current_viewport {
                app.dispatch(id, Input::Host(HostReply::ViewportChanged(viewport)))?;
            }
            app.advance_to(self.elapsed())?;
            self.finish_wheel_pinch(app, id)?;
            if self.refresh_preferences.replace(false) {
                let preferences = self.system_preferences();
                if app.runtime().host_system_preferences() != preferences {
                    app.dispatch(id, Input::Host(HostReply::SystemPreferencesChanged(preferences)))?;
                }
            }
            action(app, id)
        })();
        if matches!(&result, Err(AppError::Project { window, .. }) if *window != id) {
            // The extra windows have no mount element. Remove them so their rejected
            // projections do not block future cycles for the existing browser window.
            let extra: Vec<_> = app.runtime().windows().map(|(&window, _)| window).filter(|&window| window != id).collect();
            for window in extra {
                let _ = app.close_window(window);
            }
        }
        let dispatcher = app.runtime().module_dispatcher();
        let result = if app.runtime().is_failed() {
            result
        } else {
            let projection = self.native_views.borrow_mut().sync(app, id, &self.dom, &self.mount, &dispatcher);
            result.and_then(|value| projection.map(|()| value))
        };
        self.reconcile_editor(app, id);
        if result.is_ok()
            && let Some(history) = self.history.borrow_mut().as_mut()
            && let Err(error) = history.sync(app)
        {
            web_sys::console::error_1(&error);
        }
        let commands = app.runtime_mut().take_host_commands();
        let deadline = app.runtime().next_deadline().into_iter().chain(self.wheel_pinch_deadline()).min();
        let needs_frame = app.runtime().needs_display_frame(id);
        let closed = app.runtime().window(id).is_none() || app.runtime().is_failed();
        let background = app.runtime().window(id).map(|window| window.presentation().theme.get(ColorToken::Canvas));
        let close_guard = app.runtime().has_window_close_request(id);
        drop(slot);
        if !closed {
            self.watch_page_close(close_guard);
            for command in commands {
                if matches!(command, HostCommand::UpdateWindowPresentation { window, .. } if window == id)
                    && let Some(background) = background
                    && let Err(error) = self.page.set_theme_color(&self.document, background)
                {
                    web_sys::console::error_1(&error);
                }
                match command {
                    HostCommand::TypedNativeCommand { window, command } => {
                        if window == id {
                            let _guard = self.dom.project_guard();
                            self.native_views.borrow_mut().command(command, &dispatcher);
                        }
                    }
                    HostCommand::StartDragOut { window, items, .. } => {
                        if window == id
                            && let Some(drag) = drag
                        {
                            drag.offer(items);
                        }
                    }
                    command => self.services.borrow_mut().apply(command),
                }
            }
            self.arm(deadline);
            if needs_frame {
                self.schedule_frame();
            }
            #[cfg(feature = "webgpu")]
            if self.gpu.upgrade().is_some_and(|gpu| gpu.animating()) {
                self.request_frame();
            }
        } else {
            self.stop();
        }
        result
    }

    pub(super) fn send(&self, input: Input) {
        if let Err(error) = self.cycle(|app, id| app.dispatch(id, input)) {
            self.report_error(error);
        }
    }

    pub(super) fn tick(&self) {
        if let Err(error) = self.cycle(|_, _| Ok(())) {
            self.report_error(error);
        }
    }

    pub(super) fn tick_frame(&self, timestamp: f64) {
        #[cfg(feature = "webgpu")]
        {
            if let Some(gpu) = self.gpu.upgrade().filter(|gpu| gpu.animating()) {
                gpu.sample(self.elapsed_at(timestamp));
                self.request_frame();
            }
            // A material can animate without waking the reactive runtime or measuring DOM layout.
            if !self.runtime_frame.replace(false) {
                return;
            }
        }
        let previous = self.last_frame.replace(Some(timestamp));
        let mut telemetry_tick = None;
        if let Ok(mut slot) = self.app.try_borrow_mut()
            && let Some(app) = slot.as_mut()
            && let Some(window) = self.window.get()
        {
            let received = self.clock.now();
            // A long gap after the last requested frame does not describe the display cadence.
            let interval = previous
                .and_then(|previous| Duration::try_from_secs_f64((timestamp - previous) / 1000.0).ok())
                .filter(|interval| !interval.is_zero() && *interval <= Duration::from_millis(100));
            let runtime = app.runtime_mut();
            if let Some(interval) = interval {
                runtime.set_window_frame_interval(window, interval);
            }
            runtime.display_frame(window, self.elapsed_at(received));
            if runtime.frame_telemetry_enabled()
                && let Some(state) = runtime.window(window)
                && let Ok(target) = Duration::try_from_secs_f64(timestamp / 1000.0)
                && let Ok(received_at) = Duration::try_from_secs_f64(received / 1000.0)
            {
                let tick = FrameDisplayTick { target, received_at, interval: interval.unwrap_or_default() };
                telemetry_tick = Some((window, state.observation_revision(), tick));
            }
        }
        self.tick();
        if let Some((window, previous_observation_rev, tick)) = telemetry_tick
            && let Ok(slot) = self.app.try_borrow()
            && let Some(state) = slot.as_ref().and_then(|app| app.runtime().window(window))
            && let Some(telemetry) = state.frame_telemetry()
            && let Some(revision) = state.last_commit().and_then(|commit| commit.frame)
        {
            telemetry.record_web_frame(revision, state.observation_revision(), previous_observation_rev, tick);
        }
        if previous.is_none() && !self.stopped.get() {
            self.schedule_frame();
        }
    }

    pub(super) fn report_error(&self, error: AppError) {
        if !self.stopped.get() {
            web_sys::console::error_1(&js_error(error));
        }
    }

    pub(super) fn defer(self: &Rc<Self>, action: impl FnOnce(&Self) + 'static) {
        let weak = Rc::downgrade(self);
        spawn_local(async move {
            if let Some(driver) = weak.upgrade().filter(|driver| !driver.stopped.get()) {
                action(&driver);
            }
        });
    }

    pub(super) fn schedule_frame(&self) {
        #[cfg(feature = "webgpu")]
        self.runtime_frame.set(true);
        self.request_frame();
    }

    fn request_frame(&self) {
        if self.frame.get().is_none() {
            match self.browser.request_animation_frame(self.on_frame.as_ref().unchecked_ref()) {
                Ok(id) => self.frame.set(Some(id)),
                Err(error) => web_sys::console::error_1(&error),
            }
        }
    }

    fn arm(&self, deadline: Option<Duration>) {
        if self.alarm.get().map(|(deadline, _)| deadline) == deadline {
            return;
        }
        if let Some((_, alarm)) = self.alarm.take() {
            self.browser.clear_timeout_with_handle(alarm);
        }
        if let Some(deadline) = deadline {
            let delay = (deadline.saturating_sub(self.elapsed()).as_secs_f64() * 1000.0).ceil() as i32;
            if let Ok(alarm) =
                self.browser.set_timeout_with_callback_and_timeout_and_arguments_0(self.on_alarm.as_ref().unchecked_ref(), delay)
            {
                self.alarm.set(Some((deadline, alarm)));
            }
        }
    }

    pub(super) fn stop(&self) {
        if self.stopped.replace(true) {
            return;
        }
        self.listeners.borrow_mut().clear();
        self.resolution_watch.take();
        self.page.stop();
        self.history.take();
        self.resize.take();
        self.arm(None);
        if let Some(frame) = self.frame.take() {
            let _ = self.browser.cancel_animation_frame(frame);
        }
        self.receiver.set_onmessage(None);
        self.receiver.close();
        self.sender.close();
        self.services.borrow_mut().stop();
        if let Some(mut app) = self.app.take() {
            app.runtime_mut().set_wake(None);
            if self.attached.replace(false)
                && let Some(window) = self.window.get()
            {
                let _ = app.runtime_mut().dispatch_lifecycle(HostLifecycleEvent::WindowDetached { window });
            }
            if self.window.get().is_some() {
                let _ = app.runtime_mut().dispatch_lifecycle(HostLifecycleEvent::WillTerminate);
            }
            self.native_views.borrow_mut().clear();
            app.shutdown();
        }
    }
}
