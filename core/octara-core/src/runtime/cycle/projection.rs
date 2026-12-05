//! Project pending tree changes and feed host observations into the next round.

use super::{AppError, AppRuntime, Routed, scroll};
use crate::model::geometry::Vec2;
use crate::model::input::HostReply;
use crate::model::telemetry::CpuTimer;
use crate::runtime::app::Input;
use crate::runtime::window::{FeedbackSignal, VirtualViewportSample};
use crate::tree::NodeRef;
use crate::tree::editor::EditorSession;
use std::collections::VecDeque;

impl AppRuntime {
    pub(super) fn project(&mut self, routed: &mut VecDeque<Routed>) -> Result<(), AppError> {
        let time = self.scroll_time();
        for window in self.windows.values_mut() {
            window.refresh_scroll_windows(&mut self.world, time);
            window.reconcile_scrolls(&mut self.world, time, false);
            self.diagnostics.append(&mut window.pending.diagnostics);
            if window.pending.is_empty() && !window.force_project {
                continue;
            }
            let started = window.frame_telemetry().is_some().then(CpuTimer::start);
            window.projection_open = true;
            window.engine.set_frame_interval(window.frame_interval);
            let feedback = window
                .engine
                .project(&window.tree, &window.pending, window.options.viewport.clone(), time.now.as_secs_f64())
                .map_err(|error| AppError::Project { window: window.id, error })?;
            window.staged.merge_from(&mut window.pending);
            window.force_project = false;
            window.next_deadline = feedback.next_deadline;
            for update in feedback.updates {
                let previous = window.tree.focus();
                window.apply_scroll_feedback(&mut self.world, update, time);
                Self::note_focus(window, previous, routed);
            }
            window.update_thumb(time.now);
            window.reconcile_scrolls(&mut self.world, time, false);
            for reply in feedback.replies {
                if let HostReply::ExitFinished(ticket) = reply {
                    window.finish_exit(&mut self.world, ticket);
                } else {
                    routed.push_back(Routed::input(window.id, Input::Host(reply)));
                }
            }
            if let Some(started) = started {
                window.record_frame_project(started);
            }
            for binding in &window.feedback {
                let NodeRef::Existing { id, .. } = binding.node else { continue };
                if !self.world.is_scope_alive(binding.scope) {
                    continue;
                }
                if !window.tree.is_live(id) {
                    if window.tree.is_parked(id) {
                        let mut write = self.world.write(binding.scope, Some(window.id));
                        match binding.signal {
                            FeedbackSignal::Geometry(signal) => {
                                write.set_if_changed(signal, None);
                            }
                            FeedbackSignal::LayoutBounds(signal) => {
                                write.set_if_changed(signal, None);
                            }
                            FeedbackSignal::VirtualRowSize(signal) => {
                                write.set_if_changed(signal, None);
                            }
                            _ => {}
                        }
                    }
                    continue;
                }
                if let FeedbackSignal::ScrollWindow(subscription) = binding.signal {
                    if self.world.is_alive(subscription.window.id())
                        && self.world.is_alive(subscription.signal.id())
                        && let Some(state) = window.scroll_state(id)
                    {
                        let band = self.world.read().get(subscription.window);
                        let velocity =
                            window.engine.scroll_range(id).map_or(Vec2::default(), |range| scroll::logical_velocity(state, range));
                        if crate::runtime::scroll::exited(band, state.offset, velocity) {
                            self.world.write(binding.scope, Some(window.id)).set_if_changed(subscription.signal, state);
                        }
                    }
                    continue;
                }
                let mut write = self.world.write(binding.scope, Some(window.id));
                match binding.signal {
                    FeedbackSignal::Media(signal) => {
                        if let Some(slot) = window.tree.media_source(id) {
                            write.set_if_changed(signal, slot.state.clone());
                        }
                    }
                    FeedbackSignal::Geometry(signal) => {
                        write.set_if_changed(signal, window.engine.geometry(id));
                    }
                    FeedbackSignal::LayoutBounds(signal) => {
                        let bounds = window.tree.is_shown(id).then(|| window.engine.layout_bounds(&window.tree, id)).flatten();
                        write.set_if_changed(signal, bounds);
                    }
                    FeedbackSignal::VirtualViewport(signal) => {
                        let sample = window
                            .engine
                            .virtual_viewport_size(id)
                            .map(|size| VirtualViewportSample { size, live_resize: window.live_resize });
                        write.set_if_changed(signal, sample);
                    }
                    FeedbackSignal::VirtualRowSize(signal) => {
                        write.set_if_changed(signal, window.engine.virtual_row_size(id));
                    }
                    FeedbackSignal::Composition(signal) => {
                        let composing = window.tree.editor(id).is_some_and(|editor| editor.composition().is_some());
                        write.set_if_changed(signal, composing);
                    }
                    FeedbackSignal::Editor(signal) => {
                        let editor = EditorSession::active(&window.tree).filter(|editor| editor.id().node == id);
                        write.set_if_changed(signal, editor.and_then(|editor| editor.state()));
                    }
                    FeedbackSignal::Scroll(signal) => {
                        write.set_if_changed(signal, window.tree.scroll(id).map_or(Vec2::default(), |slot| slot.offset));
                    }
                    FeedbackSignal::ScrollWindow(_) => unreachable!(),
                    FeedbackSignal::ScrollSnapshot(snapshot) => {
                        if let Some(state) = window.scroll_snapshot_at(id, time.now)
                            && let Some(value) = write.scoped_state_mut(snapshot)
                        {
                            *value = state;
                        }
                    }
                    FeedbackSignal::ScrollState(signal) => {
                        write.set_if_changed(signal, window.scroll_state_at(id, time.now).unwrap_or_default());
                    }
                    FeedbackSignal::ScrollAnchor(signal) => {
                        write.set_if_changed(signal, window.engine.scroll_anchor(&window.tree, id));
                    }
                    FeedbackSignal::Pinned(signal) => {
                        let pinned = window
                            .tree
                            .focus()
                            .into_iter()
                            .chain(window.arbiter.captured_node())
                            .chain(window.tree.selection_endpoints())
                            .any(|node| window.tree.is_within(node, id));
                        write.set_if_changed(signal, pinned);
                    }
                }
            }
        }
        Ok(())
    }
}
