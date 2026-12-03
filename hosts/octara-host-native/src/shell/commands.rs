use super::{Shell, tracing};
use crate::os::{self, HostEvent, OsHost, OsWindowContext, PlatformEvent};
use crate::window::{HostWindow, transparent_background};
use octara::WindowOptions;
use octara::module::HostLifecycleEvent;
use octara::runtime::cycle::AppError;
use octara::runtime::{HostCommand, Input, WindowId};
use octara_core::model::ask::{Answer, ServiceError, ServiceOutcome, ServiceRequest};
use octara_core::model::geometry::Size;
use octara_core::model::input::{HostReply, InteractionEvent, TimedPacket};
use octara_core::model::native::TypedNativeCommand;
use octara_core::model::window::WindowMaterial;

impl Shell {
    fn create_window(&mut self, os: &mut dyn OsHost, id: WindowId) -> Result<(), String> {
        let Some(runtime) = self.app.runtime().window(id) else { return Ok(()) };
        let options = runtime.options().clone();
        let presentation = runtime.presentation();
        let transparent = transparent_background(&presentation.theme)
            || (os.supports_window_vibrancy() && matches!(presentation.material, WindowMaterial::Vibrancy(_)));
        let initial_fullscreen = runtime.window_geometry().fullscreen;
        let mut window =
            os.create_window(id, &options, OsWindowContext { config: &self.config, sender: self.sender.clone(), transparent })?;
        window.configure_chrome(&options);
        window.apply_presentation(
            &presentation.title,
            presentation.theme.scheme,
            presentation.material,
            presentation.status_bar,
            presentation.level,
        );
        let mut host = HostWindow::new(id, window, transparent, options.color_space)?;
        if self.device.is_none() {
            self.create_device(&host.surface())?;
        }
        if let Some(active) = os.platform_accessibility_active()
            && let Some(runtime) = self.app.runtime().window(id)
        {
            host.set_accessibility_active(runtime, active);
        }
        host.install_world_reader(self.app.runtime_mut());
        host.initial_fullscreen = initial_fullscreen;
        if host.externally_paced() {
            host.os.show();
        }
        self.windows.insert(id, host);
        self.register_module_surface(id);
        self.lifecycle(HostLifecycleEvent::WindowAttached { window: id })?;
        self.refresh_viewport(id)
    }

    pub(super) fn detach_window(&mut self, id: WindowId) -> Result<(), String> {
        self.pending_windows.remove(&id);
        self.app.runtime_mut().clear_module_native_surface(id);
        if let Some(host) = self.windows.remove(&id) {
            // Submitted commands can still refer to this window's surface. Retain it until
            // the shared queue reports completion.
            self.retired.push(host);
            self.retired.last_mut().expect("retiring window").retire();
            self.lifecycle(HostLifecycleEvent::WindowDetached { window: id })?;
        }
        Ok(())
    }

    pub(super) fn drain_commands(&mut self, os: &mut dyn OsHost) -> Result<(), String> {
        let ready = os.is_ready();
        if ready {
            for id in std::mem::take(&mut self.pending_windows) {
                self.create_window(os, id)?;
            }
        }
        let mut native_commands = Vec::new();
        for command in self.app.runtime_mut().take_host_commands() {
            match command {
                HostCommand::Opened(id) if ready => self.create_window(os, id)?,
                HostCommand::Opened(id) => {
                    self.pending_windows.insert(id);
                }
                HostCommand::Closed(id) => self.detach_window(id)?,
                HostCommand::Menus(menus) => os.set_menus(&menus),
                HostCommand::UpdateWindowPresentation { window, title, color_scheme, material, status_bar, level } => {
                    if let Some(host) = self.windows.get_mut(&window) {
                        host.os.apply_presentation(&title, color_scheme, material, status_bar, level);
                    }
                }
                HostCommand::SetAppBadge { badge } => os.set_app_badge(badge.as_deref()),
                HostCommand::RequestUserAttention { window, attention } => {
                    let id = window.filter(|id| self.windows.contains_key(id)).or_else(|| {
                        self.windows.iter().find(|(_, host)| host.os.is_focused()).or_else(|| self.windows.iter().next()).map(|(&id, _)| id)
                    });
                    let window = id.and_then(|id| self.windows.get_mut(&id));
                    if let Some(host) = window {
                        os.request_user_attention(Some(&mut *host.os), attention);
                    } else {
                        os.request_user_attention(None, attention);
                    }
                }
                HostCommand::SetWindowGeometry { window, mut geometry } => {
                    if let Some(host) = self.windows.get_mut(&window)
                        && let Some(runtime) = self.app.runtime().window(window)
                    {
                        geometry.size = geometry.size.map(|size| constrained_size(size, runtime.options()));
                        if geometry.fullscreen.is_some() {
                            host.initial_fullscreen = false;
                        }
                        host.os.set_window_geometry(geometry);
                        self.refresh_viewport(window)?;
                    }
                }
                HostCommand::FocusWindow { window } => {
                    if let Some(host) = self.windows.get_mut(&window) {
                        host.os.focus();
                    }
                }
                HostCommand::MinimizeWindow { window } => {
                    if let Some(host) = self.windows.get_mut(&window) {
                        host.os.minimize();
                    }
                }
                HostCommand::ToggleMaximizeWindow { window } => {
                    if let Some(host) = self.windows.get_mut(&window) {
                        host.os.toggle_maximize();
                        self.refresh_viewport(window)?;
                    }
                }
                HostCommand::StartWindowDrag { window } => {
                    if let Some(host) = self.windows.get_mut(&window) {
                        host.os.start_window_drag();
                    }
                }
                HostCommand::StartDragOut { window, contact, items } => {
                    if self.app.runtime().window(window).is_some()
                        && let Some(host) = self.windows.get_mut(&window)
                        && host.os.start_drag_out(items)
                        && let Some(id) = contact
                    {
                        // The native drag now owns the pointer, including the eventual release.
                        self.dispatch(window, Input::Interaction(InteractionEvent::PointerCancel { id }))?;
                    }
                }
                HostCommand::Ask { window, id, ask } => {
                    if let Some(host) = self.windows.get_mut(&window) {
                        let unhandled = match host.os.asks() {
                            Some(asks) => asks.show_ask(id, ask),
                            None => Some(ask),
                        };
                        if let Some(ask) = unhandled {
                            os::reply(&self.sender, window, HostReply::AskAnswer { id, answer: Answer::dismissed(&ask) });
                        }
                    }
                }
                HostCommand::WithdrawAsk { window, id } => {
                    if let Some(asks) = self.windows.get_mut(&window).and_then(|host| host.os.asks()) {
                        asks.withdraw_ask(id);
                    }
                }
                HostCommand::TypedNativeCommand { window, command } => native_commands.push((window, command)),
                HostCommand::OpenUrl { url } => os.open_url(&url),
                HostCommand::Service { window, id, request } => {
                    let Some(host) = self.windows.get_mut(&window) else { continue };
                    if let Some(cleanup) = host.os.request_service(id, request.clone()) {
                        host.service_cleanup.insert(id, cleanup);
                        continue;
                    }
                    let outcome = match request {
                        ServiceRequest::ReadClipboard { accept } => {
                            os.read_clipboard(accept).map_or(ServiceOutcome::Error(ServiceError::Unavailable), ServiceOutcome::Clipboard)
                        }
                        ServiceRequest::WriteClipboard { items } => {
                            os.write_clipboard(&items).map_or_else(ServiceOutcome::Error, |()| ServiceOutcome::ClipboardWritten)
                        }
                        ServiceRequest::Print { .. } => ServiceOutcome::Error(ServiceError::Unavailable),
                    };
                    os::reply(&self.sender, window, HostReply::ServiceReply { id, outcome });
                }
            }
        }
        self.synchronize(os)?;
        for (window, command) in native_commands {
            self.send_typed_native_command(window, command);
        }
        Ok(())
    }

    fn send_typed_native_command(&mut self, window: WindowId, command: TypedNativeCommand) {
        let runtime = self.app.runtime();
        let Some(window_runtime) = runtime.window(window) else { return };
        let tree = window_runtime.tree();
        let node = command.id.node();
        if tree.is_live(node)
            && tree.native(node).is_some_and(|native| native.live)
            && let Some(host) = self.windows.get_mut(&window)
        {
            let dispatcher = runtime.module_dispatcher();
            if host.native_mounts.command(command, &dispatcher) && host.native_mounts.wants_display_tick() {
                host.request_frame();
            }
        }
    }

    pub(super) fn refresh_viewport(&mut self, window: WindowId) -> Result<(), String> {
        if let Some(host) = self.windows.get_mut(&window) {
            host.os.prepare_window_metrics();
            let viewport = host.viewport();
            let active = host.os.in_live_resize();
            let geometry = host.os.window_geometry(viewport);
            let chrome = host.os.window_chrome();
            let chrome_changed = std::mem::replace(&mut host.chrome, chrome) != chrome;
            let Some(runtime) = self.app.runtime().window(window) else { return Ok(()) };
            let geometry_changed = runtime.window_geometry() != geometry;
            let viewport_changed = runtime.options().viewport != viewport;
            if viewport_changed {
                // Fence the prior publication only when the runtime is about to receive new geometry.
                // AppKit can report a settled viewport again when the display tick configures its surface.
                if let Some(engine) = runtime.host_engine::<octara_pipeline::NativeEngine>() {
                    engine.invalidate_geometry();
                }
            }
            if active || runtime.in_live_resize() {
                let viewport_changed = viewport_changed || runtime.in_live_resize() != active;
                let keyboard_open = host.os.scene().is_some_and(|scene| scene.keyboard_open());
                let inputs = [
                    geometry_changed.then_some(HostReply::GeometryChanged(geometry)),
                    viewport_changed.then_some(HostReply::LiveResize { viewport, active }),
                    chrome_changed.then_some(HostReply::ChromeChanged(chrome)),
                ];
                if inputs.iter().all(Option::is_none) {
                    return Ok(());
                }
                // The geometry and viewport belong to one display tick. Settle them
                // together so native resize cannot publish an intermediate layout.
                self.flush_frame_input(None)?;
                let time = self.input_time();
                self.app.runtime_mut().set_keyboard_open(window, keyboard_open);
                let inputs = inputs.into_iter().flatten().map(Input::Host);
                if let Some(hook) = &mut self.hook {
                    for input in inputs.clone() {
                        hook.before_input(&self.app, window, &input);
                    }
                }
                let inputs = inputs.map(|input| TimedPacket::at(input, None));
                return match tracing::dispatch_frame_inputs(&mut self.app, &mut self.hook, window, inputs, time, Some(keyboard_open)) {
                    Ok(_) | Err(AppError::UnknownWindow(_)) => Ok(()),
                    Err(error) => Err(error.to_string()),
                };
            }
            if geometry_changed {
                self.dispatch(window, Input::Host(HostReply::GeometryChanged(geometry)))?;
            }
            if self.app.runtime().window(window).is_some_and(|runtime| runtime.options().viewport != viewport) {
                self.dispatch(window, Input::Host(HostReply::ViewportChanged(viewport)))?;
            }
            if chrome_changed {
                self.dispatch(window, Input::Host(HostReply::ChromeChanged(chrome)))?;
            }
        }
        Ok(())
    }

    fn synchronize(&mut self, os: &mut dyn OsHost) -> Result<(), String> {
        let mut upcoming = Vec::new();
        os.drain_platform_events(&mut upcoming);
        let runtime = self.app.runtime_mut();
        let dispatcher = runtime.module_dispatcher();
        for host in self.windows.values_mut() {
            let Some(engine) = runtime.window(host.id).and_then(|window| window.host_engine::<octara_pipeline::NativeEngine>()) else {
                continue;
            };
            if engine.latest().is_some_and(|frame| Some(frame.number) != host.synchronized) {
                host.synchronize_native(runtime, &dispatcher);
                let window = runtime.window(host.id).expect("attached runtime window");
                let engine = window.host_engine::<octara_pipeline::NativeEngine>().expect("native window engine");
                let frame = engine.latest().expect("settled native frame");
                host.synchronize(window, frame);
                let tree = window.tree();
                for id in tree.native_nodes() {
                    let native = tree.native(id).expect("indexed native");
                    let live = host.native_mounts.contains(id.into());
                    if live != native.live {
                        upcoming.push(HostEvent {
                            window: host.id,
                            input: Input::Host(HostReply::NativeLive { target: tree.guard(id), live }),
                        });
                    }
                }
                for request in &frame.measurements {
                    if let Some(size) = host.native_mounts.measure(request) {
                        upcoming.push(HostEvent {
                            window: host.id,
                            input: Input::Host(HostReply::NativeMeasurement { ticket: request.ticket, size }),
                        });
                    }
                }
            }
            let mut input = Vec::new();
            if let Some(scene) = host.os.scene() {
                scene.drain_scene_events(&mut input);
            }
            host.os.text_input().drain_text_input(&mut input);
            upcoming.extend(input.into_iter().map(|input| HostEvent { window: host.id, input }));
        }
        if !upcoming.is_empty() {
            for HostEvent { window, input } in upcoming {
                self.dispatch(window, input)?;
            }
            self.sender.send_event(PlatformEvent::UserWake);
        }
        Ok(())
    }
}

fn constrained_size(mut size: Size, options: &WindowOptions) -> Size {
    if size.width.is_finite() && size.height.is_finite() && size.width > 0.0 && size.height > 0.0 {
        if let Some(max) = options.max_size {
            size.width = size.width.min(max.width);
            size.height = size.height.min(max.height);
        }
        if let Some(min) = options.min_size {
            size.width = size.width.max(min.width);
            size.height = size.height.max(min.height);
        }
    }
    size
}
