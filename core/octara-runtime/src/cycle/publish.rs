//! Publish settled frames and host commands, or roll back open projections.

use super::AppRuntime;
use crate::app::{AppCommand, HostCommand};
use crate::module::{ModuleObservation, ModuleObservationKind};
use octara_model::telemetry::CpuTimer;
use octara_tree::TreeDelta;

impl AppRuntime {
    pub(super) fn publish(&mut self, rounds: usize) {
        let now = self.now();
        for window in self.windows.values_mut().filter(|window| window.projection_open) {
            let started = window.frame_telemetry().is_some().then(CpuTimer::start);
            if let Some((_, handler)) = window.back
                && window.named_command("navigation.back").is_none_or(|(_, current)| handler != current)
            {
                window.back = None;
            }
            #[cfg(debug_assertions)]
            if window.authoring.inspecting_paint {
                window.authoring.previous_devtools_draw = window.last_commit.as_ref().and_then(|commit| commit.draw.clone());
            }
            window.last_commit = Some(window.engine.commit());
            window.committed_at = Some(now);
            window.settled = Some(octara_model::identity::WindowRev { tree: window.tree.revision(), viewport: window.viewport_rev });
            window.observation_rev = window.observation_rev.checked_add(1).expect("observation revision exhausted");
            window.staged = TreeDelta::default();
            window.projection_open = false;
            if let Some(started) = started {
                window.publish_frame_telemetry(self.frame_cycle, started, rounds);
            }
        }
        for window in self.windows.values_mut() {
            let mut changed = !window.presentation_published;
            if let Some(presentation) = window.pending_presentation.take()
                && presentation != window.options.presentation
            {
                window.options.presentation = presentation;
                changed = true;
            }
            if changed {
                let presentation = window.presentation();
                self.staged_host.push(HostCommand::UpdateWindowPresentation {
                    window: window.id,
                    title: presentation.title.clone(),
                    color_scheme: presentation.theme.scheme,
                    material: presentation.material,
                    status_bar: presentation.status_bar,
                    level: presentation.level,
                });
                window.presentation_published = true;
            }
            let Some(key) = &window.options.persistence_key else { continue };
            let geometry = window.geometry;
            if self.window_geometry.get(key) != Some(&geometry)
                && [geometry.size.width, geometry.size.height, geometry.scale].into_iter().all(|value| value.is_finite() && value > 0.0)
            {
                self.window_geometry.insert(key.clone(), geometry);
                if !geometry.maximized && !geometry.fullscreen {
                    self.normal_window_geometry.insert(key.clone(), geometry);
                }
            }
        }
        if self.published_badge != self.app_badge {
            self.published_badge.clone_from(&self.app_badge);
            self.staged_host.push(HostCommand::SetAppBadge { badge: self.app_badge.clone() });
        }
        let menu_window = self.menu_window.filter(|id| self.windows.contains_key(id)).or_else(|| self.windows.keys().next().copied());
        self.menu_window = menu_window;
        let menus = || menu_window.into_iter().flat_map(|id| self.windows[&id].authoring.menus(&self.world));
        if !menus().eq(&self.published_menus) {
            self.published_menus = menus().cloned().collect();
            self.staged_host.push(HostCommand::Menus(self.published_menus.clone()));
        }
        let at = self.now();
        let trace = self.observes_modules();
        let mut observations = Vec::new();
        self.staged_host.retain(|command| {
            let HostCommand::TypedNativeCommand { window, command } = command else { return true };
            let Some(state) = self.windows.get(window) else { return false };
            let node = command.id.node();
            let Some(view) = state.tree.native(node) else { return false };
            if !state.tree.is_live(node) || !view.live || view.props.is_none() {
                return false;
            }
            if trace {
                observations.push(ModuleObservation {
                    at,
                    kind: ModuleObservationKind::NativeCommand,
                    module: view.kind.into(),
                    name: command.name.into(),
                    ticket: Some(command.ticket),
                    payload: command.inspect.clone(),
                });
            }
            true
        });
        for observation in observations {
            self.observe_module(observation);
        }
        self.published_host.append(&mut self.staged_host);
    }

    pub(super) fn rollback(&mut self) {
        self.discard_module_requests();
        self.staged_host.retain(|command| !matches!(command, HostCommand::TypedNativeCommand { .. }));
        self.commands.queued.retain(|command| !matches!(command, AppCommand::TypedNativeCommand { .. }));
        for window in self.windows.values_mut().filter(|window| window.projection_open) {
            window.engine.rollback();
            window.staged.merge(std::mem::take(&mut window.pending));
            window.pending = std::mem::take(&mut window.staged);
            window.projection_open = false;
            window.force_project = true;
            window.settled = None;
        }
        if self.failed {
            for window in self.windows.values_mut() {
                window.abort_mount_state(&mut self.world);
            }
        }
    }
}
