//! Route editor session events to retained edits and author callbacks.

use super::{AppRuntime, Routed};
use crate::model::identity::WindowId;
use crate::model::input::{CommitKind, EditorEvent, InteractionEvent, Key};
use crate::runtime::window::HandlerEvent;
use crate::tree::arbiter::InteractionContext;
use crate::tree::editor::{EditorAction, EditorProposal, EditorSession};
use crate::tree::tables::HandlerKind;
use crate::tree::{NodeId, RuntimeOp};
use std::collections::VecDeque;

impl AppRuntime {
    pub(super) fn route_editor(&mut self, id: WindowId, event: EditorEvent, routed: &mut VecDeque<Routed>) -> bool {
        self.route_editor_with_insert_kind(id, event, CommitKind::Typing, routed)
    }

    pub(super) fn route_editor_with_insert_kind(
        &mut self,
        id: WindowId,
        event: EditorEvent,
        insert_kind: CommitKind,
        routed: &mut VecDeque<Routed>,
    ) -> bool {
        let node = event.session().node;
        let window = &self.windows[&id];
        let geometry = if matches!(event, EditorEvent::Command { .. }) { window.engine.text_geometry(&window.tree, node) } else { None };
        let Some(action) =
            EditorSession::active(&window.tree).and_then(|session| session.route_input(event, geometry.as_ref(), insert_kind).ok())
        else {
            return false;
        };
        match action {
            EditorAction::Apply(update) => {
                let window = self.windows.get_mut(&id).expect("known window");
                window.apply(RuntimeOp::EditorApply { node, update });
                true
            }
            EditorAction::Propose(proposal) => {
                self.invoke_editor_input(id, node, &proposal);
                if let Some(window) = self.windows.get_mut(&id) {
                    window.propose_edit(node, proposal);
                }
                true
            }
            EditorAction::KeyIntercept(key) => {
                if self.route_transfer_key(id, key, routed) {
                    return true;
                }
                if key.requests_context_menu() && self.context_menu(id, node, None) {
                    return true;
                }
                if self.invoke_node(id, node, HandlerKind::Key, HandlerEvent::Key(key)).consumed || self.invoke_shortcut(id, key) {
                    return true;
                }
                let tree = &self.windows[&id].tree;
                if key.key == Key::Enter
                    && key.modifiers.is_empty()
                    && tree.editor(node).is_some_and(|editor| editor.submit_on_enter && editor.composition().is_none())
                    && tree.handler(node, HandlerKind::Submit).is_some()
                {
                    self.invoke_node(id, node, HandlerKind::Submit, HandlerEvent::Key(key));
                    return true;
                }
                if matches!(key.key, Key::Tab | Key::Escape) {
                    let now = self.now();
                    let window = self.windows.get_mut(&id).expect("known window");
                    let context = InteractionContext { now, keyboard_open: window.keyboard_open, ..InteractionContext::default() };
                    let decision = window.arbiter.handle(&window.tree, InteractionEvent::Key(key), context);
                    return self.offer_decision(id, decision, routed);
                }
                false
            }
            EditorAction::Clipboard(command) => self.editor_clipboard(id, command),
            EditorAction::Handled => true,
            EditorAction::Unhandled => false,
        }
    }

    fn invoke_editor_input(&mut self, id: WindowId, node: NodeId, proposal: &EditorProposal) {
        let handler = self.windows.get(&id).and_then(|window| window.tree.handler(node, HandlerKind::Input));
        if let Some(handler) = handler {
            self.invoke(id, handler, HandlerEvent::EditorInput { node, value: proposal.value() });
        }
    }
}
