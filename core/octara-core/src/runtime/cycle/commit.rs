//! Commit tree transactions, retire scope work, and reconcile interaction state.

use super::{AppError, AppRuntime, Routed};
use crate::model::identity::WindowId;
use crate::runtime::window::FeedbackSignal;
use crate::tree::arbiter::InteractionIntent;
use crate::tree::{NodeRef, RuntimeOp};
use std::collections::VecDeque;
use std::time::Duration;

impl AppRuntime {
    // Apply the staged theme before committing buffered tree changes.
    fn prepare_presentation(&mut self, routed: &mut VecDeque<Routed>) {
        let system_scheme = self.host_color_scheme();
        for window in self.windows.values_mut() {
            for update in window.authoring.presentation_updates(&mut self.world) {
                update.apply(window.pending_presentation.get_or_insert_with(|| window.options.presentation.clone()));
            }
            let Some(presentation) = &mut window.pending_presentation else { continue };
            if let Some(scheme) = system_scheme {
                presentation.theme.resolve_system_color_scheme(scheme);
            }
            let theme = &presentation.theme;
            let material = presentation.material;
            #[cfg(debug_assertions)]
            let preview = window.authoring.theme_probe.as_ref().map(|probe| probe(theme));
            #[cfg(debug_assertions)]
            let theme = preview.as_ref().unwrap_or(theme);
            if window.tree.theme() != theme {
                let op = RuntimeOp::ThemeChanged(Box::new(theme.clone()));
                let previous = window.tree.focus();
                let width = window.options.viewport.size.width;
                let breakpoint = theme.breakpoint_of(width);
                window.apply(op);
                window.apply(RuntimeOp::SetViewportContext {
                    breakpoint,
                    width,
                    touch: window.arbiter.touch_mode() || window.options.touch,
                });
                let mut write = self.world.write(window.scope, Some(window.id));
                window.env.update_theme(&mut write, window.tree.theme());
                window.env.update_viewport(&mut write, &window.options.viewport, window.tree.theme());
                Self::note_focus(window, previous, routed);
                window.force_project = true;
            }
            window.force_project |= window.engine.set_window_material(material);
        }
    }

    pub(super) fn commit(&mut self, routed: &mut VecDeque<Routed>, pending_at: Option<(WindowId, Duration)>) -> Result<(), AppError> {
        self.prepare_presentation(routed);
        let now = self.now();
        for window in self.windows.values_mut() {
            let previous = window.tree.focus();
            window.discard_retiring_allocations(&self.world);
            if let Err(rejected) = window.commit_tree(&mut self.world) {
                self.failed = true;
                return Err(AppError::Transaction { window: window.id, reason: rejected.reason });
            }
            Self::note_focus(window, previous, routed);
            for scope in std::mem::take(&mut window.work.retire_scopes) {
                if self.world.is_scope_alive(scope) {
                    self.world.dispose(scope);
                }
            }
            let dead_bindings: Vec<_> = window
                .bindings
                .iter()
                .filter_map(|(&observer, binding)| {
                    matches!(binding.node, NodeRef::Existing { id, .. } if !window.tree.is_live(id) && !window.tree.is_parked(id))
                        .then_some(observer)
                })
                .collect();
            for id in dead_bindings {
                self.world.retire_node(id);
                window.bindings.remove(&id);
            }
            window.structures.retain(|&observer, _| self.world.is_alive(observer));
            window.bindings.retain(|&observer, _| self.world.is_alive(observer));
            window.handlers.retain(|_, handler| self.world.is_scope_alive(handler.scope));
            window.feedback.retain(|entry| {
                if let FeedbackSignal::Editor(signal) = entry.signal
                    && !matches!(entry.node, NodeRef::Existing { id, .. } if window.tree.is_live(id))
                {
                    if self.world.is_alive(signal.id()) {
                        self.world.write(window.scope, Some(window.id)).set_if_changed(signal, None);
                    }
                    return matches!(entry.node, NodeRef::Existing { id, .. } if window.tree.is_parked(id))
                        && self.world.is_scope_alive(entry.scope);
                }
                self.world.is_scope_alive(entry.scope)
            });
            window.reveal.retain(|entry| self.world.is_scope_alive(entry.scope));
            window.copy_rows.retain(|entry| self.world.is_scope_alive(entry.scope));
            window.authoring.prune(&self.world);

            // A delayed contact can still cancel a hold before its source deadline.
            let interaction_time = pending_at.filter(|(id, _)| *id == window.id).map_or(now, |(_, at)| now.min(at));
            let decision = window.arbiter.reconcile(&window.tree, interaction_time);
            self.world.write(window.scope, Some(window.id)).set_if_changed(window.interaction.drag_preview, window.arbiter.drag_preview());
            window.scrollbar_hovered =
                window.scrollbar_hovered.filter(|key| window.arbiter.pointer_hover_active() && window.tree.is_interactive(key.node));
            window.force_project |= window.engine.update_scrollbars(window.scrollbar_hovered, window.arbiter.dragged_scrollbar());
            for op in decision.operations {
                let previous = window.tree.focus();
                Self::apply_and_note_hover(window, op, routed);
                Self::note_focus(window, previous, routed);
            }
            routed.extend(decision.intents.into_iter().map(|intent| Routed::Intent(window.id, intent)));
            if let Some(gesture) = window.arbiter.advance_gestures(&window.tree, interaction_time) {
                routed.push_back(Routed::Intent(window.id, InteractionIntent::Gesture(gesture)));
            }
        }
        self.tasks.cancel_retired_scopes(&self.world);
        self.cancel_platform_work();
        self.world
            .run_watch_effects_with_tree(&mut self.commands, &self.tasks.spawner(), |id| self.windows.get(&id).map(|window| &window.tree));
        Ok(())
    }
}
