//! Route host replies and apply application commands at the cycle boundary.

use super::{AppError, AppRuntime, Routed};
use crate::model::ask::{AskId, ServiceId};
use crate::model::geometry::Vec2;
use crate::model::identity::{NativeId, WindowId};
use crate::model::input::{BackPhase, HostReply, KeyEvent};
use crate::model::native::TypedNativeEvent;
use crate::model::system::UrlPayload;
use crate::model::telemetry::CpuTimer;
use crate::runtime::app::{AppCommand, HostCommand, Input, PendingAsk, PendingService};
use crate::runtime::arena::ScopeId;
use crate::runtime::module::{ModuleObservation, ModuleObservationKind};
use crate::runtime::window::{HandlerEvent, HandlerOutcome};
use crate::tree::editor::EditorSession;
use crate::tree::tables::{HandlerId, HandlerKind};
use crate::tree::{NodeId, NodeRef, RuntimeOp, ScrollUpdate};
use std::collections::VecDeque;

impl AppRuntime {
    /// Whether the window has a close guard in a live scope.
    pub fn has_window_close_request(&self, window: WindowId) -> bool {
        self.windows.get(&window).is_some_and(|window| window.authoring.close_request(&self.world).is_some())
    }

    /// Run the close guard when the host owns the close decision. Apply its effects on the next cycle.
    pub fn check_window_close(&mut self, window: WindowId) -> Result<bool, AppError> {
        self.require_active()?;
        if !self.windows.contains_key(&window) {
            return Err(AppError::UnknownWindow(window));
        }
        Ok(self.guarded(|app| app.invoke_close_request(window)))
    }

    fn invoke_close_request(&mut self, window: WindowId) -> bool {
        let callback = self.windows[&window].authoring.close_request(&self.world);
        callback.is_none_or(|(scope, callback)| callback(&mut self.write(scope, window)))
    }

    pub(super) fn route_host(&mut self, id: WindowId, reply: HostReply, routed: &mut VecDeque<Routed>) -> bool {
        match reply {
            reply @ (HostReply::ViewportChanged(_) | HostReply::LiveResize { .. }) => {
                let window = self.windows.get_mut(&id).expect("known window");
                let viewport = match reply {
                    HostReply::LiveResize { viewport, active } => {
                        if window.live_resize != active {
                            window.live_resize = active;
                            window.engine.set_live_resize(active);
                            window.force_project = true;
                        }
                        viewport
                    }
                    HostReply::ViewportChanged(viewport) => viewport,
                    _ => unreachable!(),
                };
                if window.options.viewport != viewport {
                    window.options.viewport = viewport.clone();
                    window.viewport_rev.0 = window.viewport_rev.0.checked_add(1).expect("viewport revision exhausted");
                    window.force_project = true;
                    let breakpoint = window.tree.theme().breakpoint_of(viewport.size.width);
                    let mut write = self.world.write(window.scope, Some(id));
                    let width = viewport.size.width;
                    let scale = viewport.scale;
                    window.env.update_viewport(&mut write, &viewport, window.tree.theme());
                    write.set_if_changed(window.viewport_source, viewport);
                    let touch = window.arbiter.touch_mode() || window.options.touch;
                    self.apply_operation(id, RuntimeOp::SetViewportScale(scale), routed);
                    self.apply_operation(id, RuntimeOp::SetViewportContext { breakpoint, width, touch }, routed);
                }
                true
            }
            HostReply::ChromeChanged(chrome) => {
                let window = &self.windows[&id];
                self.world.write(window.scope, Some(id)).set_if_changed(window.chrome_source, chrome);
                true
            }
            HostReply::GeometryChanged(geometry) => {
                let window = self.windows.get_mut(&id).expect("known window");
                if window.geometry.position != geometry.position {
                    window.arbiter.window_moved();
                }
                window.geometry = geometry;
                self.world.write(window.scope, Some(id)).set_if_changed(window.geometry_source, geometry);
                true
            }
            HostReply::SystemPreferencesChanged(preferences) => {
                self.update_system_preferences(preferences);
                true
            }
            HostReply::CloseRequested => {
                if self.invoke_close_request(id) {
                    self.commands.queued.push_back(AppCommand::Close(id));
                }
                true
            }
            HostReply::FocusChanged { target, visible } => {
                let node = target.and_then(|target| target.node());
                self.apply_operation(id, RuntimeOp::SetFocus { node, visible }, routed);
                if let Some(window) = self.windows.get_mut(&id)
                    && window.tree.focus() != node
                {
                    window.force_project = true;
                }
                true
            }
            HostReply::ScrollChanged { target, offset, at_end } => {
                let window = self.windows.get_mut(&id).expect("known window");
                let Some(node) = target.node() else { return false };
                let Some(slot) = window.tree.scroll(node).filter(|slot| slot.requested.is_none() && slot.offset != offset) else {
                    return false;
                };
                if !offset.x.is_finite() || !offset.y.is_finite() {
                    return false;
                }
                if offset.y < slot.offset.y && !at_end {
                    window.apply(RuntimeOp::ReleaseFollowTail { node });
                } else if offset.y > slot.offset.y && at_end {
                    window.apply(RuntimeOp::ResumeFollowTail { node });
                }
                window.apply_external_scroll(node, offset);
                true
            }
            HostReply::FilesDropped { target, files } => {
                let Some(handler) = self.windows[&id].file_drop_handler(target) else { return false };
                if files.is_empty() {
                    return false;
                }
                self.invoke(id, handler, HandlerEvent::FileDrop(&files));
                true
            }
            HostReply::Paste(event) => self.deliver_paste(id, None, event, routed),
            HostReply::MenuCommand { name, chord } => {
                if chord.is_some()
                    && EditorSession::active(&self.windows[&id].tree).is_some_and(|session| session.editor().composition().is_some())
                {
                    return true;
                }
                self.invoke_command(id, &name)
            }
            HostReply::AskAnswer { id: ask, answer } => {
                let Some(pending) = self.asks.get(&ask.0) else { return false };
                if id != pending.window || !self.world.is_scope_alive(pending.scope) || !answer.fits(&pending.ask) {
                    return false;
                }
                let pending = self.asks.remove(&ask.0).expect("validated ask");
                (pending.done)(&mut self.write(pending.scope, id), answer);
                true
            }
            HostReply::ServiceReply { id: service, outcome } => {
                let Some(pending) = self.services.get(&service.0) else { return false };
                if id != pending.window || !self.world.is_scope_alive(pending.scope) {
                    return false;
                }
                let pending = self.services.remove(&service.0).expect("validated service");
                (pending.done)(&mut self.write(pending.scope, id), outcome);
                true
            }
            HostReply::ExitFinished(ticket) => {
                let window = self.windows.get_mut(&id).expect("reply window");
                if !window.tree.accepts_exit(ticket) {
                    return false;
                }
                let previous = window.tree.focus();
                window.finish_exit(&mut self.world, ticket);
                Self::note_focus(window, previous, routed);
                true
            }
            HostReply::NativeLive { target, live } => {
                let Some(node) = target.node().filter(|_| self.windows[&id].tree.contains_target(target)) else { return false };
                self.apply_operation(id, RuntimeOp::SetNativeLive { node, live }, routed);
                true
            }
            HostReply::DocumentSelection { selection } => {
                let Some((target, [anchor, focus])) = selection else { return self.clear_document_selection(id, routed) };
                let tree = &self.windows[&id].tree;
                let Some(region) = target.node().filter(|_| tree.contains_target(target)) else { return false };
                let selection = [(anchor.node, anchor.offset), (focus.node, focus.offset)];
                if selection[0] == selection[1] || !tree.valid_doc_selection(region, selection) {
                    return false;
                }
                if tree.doc_selection(region) != Some(selection) {
                    self.set_document_selection(id, region, selection, routed);
                }
                true
            }
            HostReply::SemanticAction { target, action } => self.route_semantic(id, target, action, routed),
            HostReply::ActivateRequested { target } => self.activate_guarded(id, target),
            HostReply::ContextMenuRequested { target } => {
                target.node().is_some_and(|node| self.windows[&id].tree.is_interactive(node) && self.context_menu(id, node, None))
            }
            reply @ HostReply::NativeMeasurement { .. } => {
                let window = self.windows.get_mut(&id).expect("known window");
                let accepted = window.engine.accept_native_reply(&reply);
                window.force_project |= accepted;
                accepted
            }
        }
    }

    pub(crate) fn route_typed_native_event(&mut self, window: WindowId, id: NativeId, event: TypedNativeEvent) -> bool {
        let started = self.frame_telemetry_enabled().then(CpuTimer::start);
        let Some(state) = self.windows.get(&window) else { return false };
        let node = id.node();
        let Some(view) = state.tree.native(node) else { return false };
        if state.settled.is_none() || !state.tree.is_live(node) || view.props.is_none() {
            return false;
        }
        if self.observes_modules() {
            self.observe_module(ModuleObservation {
                at: self.now(),
                kind: ModuleObservationKind::NativeEvent,
                module: view.kind.into(),
                name: event.name.into(),
                ticket: None,
                payload: event.inspect.clone(),
            });
        }
        let consumed = self.invoke_node(window, node, HandlerKind::Native, HandlerEvent::TypedNative(&event)).consumed;
        if let Some(started) = started {
            self.record_frame_ingress(window, started.elapsed());
        }
        consumed
    }

    pub(super) fn invoke_node(&mut self, id: WindowId, node: NodeId, kind: HandlerKind, event: HandlerEvent<'_>) -> HandlerOutcome {
        let handler = self.windows.get(&id).and_then(|window| window.tree.handler(node, kind));
        handler.map_or_default(|handler| self.invoke(id, handler, event))
    }

    pub(super) fn invoke(&mut self, id: WindowId, handler: HandlerId, event: HandlerEvent<'_>) -> HandlerOutcome {
        let Some(window) = self.windows.get(&id) else { return HandlerOutcome::default() };
        let Some(callback) = window.handlers.get(&handler) else {
            return HandlerOutcome::default();
        };
        let scope = callback.scope;
        if !self.world.is_scope_alive(scope) {
            return HandlerOutcome::default();
        }
        (callback.call)(&mut window.write(&mut self.world, scope, self.tasks.spawner(), &mut self.commands), &event)
    }

    pub(super) fn write(&mut self, scope: ScopeId, window: WindowId) -> crate::runtime::WriteCx<'_> {
        self.windows[&window].write(&mut self.world, scope, self.tasks.spawner(), &mut self.commands)
    }

    pub(super) fn invoke_shortcut(&mut self, id: WindowId, key: KeyEvent) -> bool {
        let window = &self.windows[&id];
        let Some((scope, callback)) = window.authoring.shortcut(&self.world, key, window.shortcut_modifier) else {
            return false;
        };
        callback(&mut window.write(&mut self.world, scope, self.tasks.spawner(), &mut self.commands));
        true
    }

    pub(super) fn invoke_open_url(&mut self, id: WindowId, url: &UrlPayload) -> bool {
        let window = &self.windows[&id];
        window.authoring.open_urls.iter().rev().any(|&(scope, ref callback)| {
            self.world.is_scope_alive(scope)
                && callback(&mut window.write(&mut self.world, scope, self.tasks.spawner(), &mut self.commands), url)
        })
    }

    pub(super) fn invoke_command(&mut self, id: WindowId, name: &str) -> bool {
        let handler = self.windows.get(&id).and_then(|window| window.named_command(name));
        handler.is_some_and(|(_, handler)| self.invoke(id, handler, HandlerEvent::Command(name)).consumed)
    }

    pub(super) fn back_gesture(&mut self, id: WindowId, token: u64, phase: BackPhase) -> bool {
        let state = self.windows.get_mut(&id).expect("known window");
        let candidate = state.named_command("navigation.back").map(|(_, handler)| (token, handler));
        match phase {
            BackPhase::Started => {
                state.back = candidate;
                candidate.is_some()
            }
            BackPhase::Progress(progress) => progress.is_finite() && candidate.is_some() && state.back == candidate,
            BackPhase::Cancelled => {
                if state.back.is_some_and(|(id, _)| id == token) {
                    state.back = None;
                    true
                } else {
                    false
                }
            }
            BackPhase::Completed => {
                if state.back.is_none_or(|(id, _)| id != token) {
                    return false;
                }
                let started = state.back.take();
                candidate
                    .filter(|candidate| started == Some(*candidate))
                    .is_some_and(|(_, handler)| self.invoke(id, handler, HandlerEvent::Command("navigation.back")).consumed)
            }
        }
    }

    pub(super) fn drain_commands(&mut self, routed: &mut VecDeque<Routed>) {
        let queued = std::mem::take(&mut self.commands.queued);
        for command in queued {
            match command {
                AppCommand::Open { id, options, root } => self.insert_window(id, *options, root),
                AppCommand::Close(id) => self.remove_window(id),
                AppCommand::WindowControl { window, command } => {
                    if self.windows.contains_key(&window) {
                        self.staged_host.push(command);
                    }
                }
                AppCommand::WindowPresentation { window, update } => {
                    if let Some(window) = self.windows.get_mut(&window) {
                        update.apply(window.pending_presentation.get_or_insert_with(|| window.options.presentation.clone()));
                    }
                }
                AppCommand::SetAppBadge(badge) => self.app_badge = badge,
                AppCommand::RequestUserAttention { window, attention } => {
                    self.staged_host.push(HostCommand::RequestUserAttention { window, attention });
                }
                AppCommand::Focus { window, test_id } => {
                    let target = if let Some(test_id) = test_id {
                        let Some(state) = self.windows.get(&window) else { continue };
                        let [node] = state.tree.named_nodes(&test_id) else { continue };
                        Some(*node)
                    } else {
                        None
                    };
                    self.apply_operation(window, RuntimeOp::SetFocus { node: target, visible: true }, routed);
                }
                AppCommand::Command { window, name, after_commit } => {
                    if after_commit {
                        routed.push_back(Routed::Command(window, name));
                    } else {
                        self.invoke_command(window, &name);
                    }
                }
                AppCommand::Scroll { window, node, offset } => {
                    self.apply_operation(
                        window,
                        RuntimeOp::UpdateScroll { node, update: ScrollUpdate::Request { target: offset } },
                        routed,
                    );
                }
                AppCommand::ScrollEnd { window, container } => {
                    let Some(state) = self.windows.get(&window) else { continue };
                    let [node] = state.tree.named_nodes(&container) else { continue };
                    let Some(scroll) = state.tree.scroll(*node) else { continue };
                    let node = *node;
                    let target = Vec2::new(scroll.offset.x, f32::MAX);
                    self.apply_operation(window, RuntimeOp::ResumeFollowTail { node }, routed);
                    self.apply_operation(window, RuntimeOp::UpdateScroll { node, update: ScrollUpdate::Request { target } }, routed);
                }
                AppCommand::Reveal { window, container, key } => {
                    let Some(state) = self.windows.get(&window) else { continue };
                    let [container] = state.tree.named_nodes(&container) else { continue };
                    let callback = state.reveal.iter().find(|entry| {
                        matches!(
                            entry.node, NodeRef::Existing { id, .. } if id == *container
                        ) && self.world.is_scope_alive(entry.scope)
                    });
                    if let Some(callback) = callback {
                        let offset = state.scroll_state_at(*container, self.now()).map_or_else(Vec2::default, |scroll| scroll.offset);
                        let mut write = state.write(&mut self.world, callback.scope, self.tasks.spawner(), &mut self.commands);
                        (callback.call)(&mut write, key.as_ref(), offset);
                    }
                }
                AppCommand::Ask { window, scope, ask, done } => {
                    if self.windows.contains_key(&window) && self.world.is_scope_alive(scope) {
                        let id = self.next_request();
                        self.asks.insert(id, PendingAsk { window, scope, ask: ask.clone(), done });
                        self.staged_host.push(HostCommand::Ask { window, id: AskId(id), ask });
                    }
                }
                AppCommand::Service { window, scope, request, done } => {
                    if self.windows.contains_key(&window) && self.world.is_scope_alive(scope) {
                        let id = self.next_request();
                        self.services.insert(id, PendingService { window, scope, done });
                        self.staged_host.push(HostCommand::Service { window, id: ServiceId(id), request });
                    }
                }
                AppCommand::SearchMarks(window, region, marks) => {
                    self.apply_operation(window, RuntimeOp::SearchMarks { region, marks }, routed);
                }
                AppCommand::EditorEdit { window, event } => routed.push_back(Routed::input(window, Input::Editor(event))),
                AppCommand::Paste { window, target, event } => {
                    self.deliver_paste(window, Some(target), event, routed);
                }
                AppCommand::TypedNativeCommand { window, command } => {
                    self.staged_host.push(HostCommand::TypedNativeCommand { window, command });
                }
            }
        }
    }
}
