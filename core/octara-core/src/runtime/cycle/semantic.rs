//! Dispatch the same named and standard intents on all UI hosts.

use super::{AppRuntime, Routed};
use crate::model::{
    geometry::Vec2,
    identity::{NodeId, TargetGuard, WindowId},
    input::{EditorEvent, LinkEventKind, Modifiers},
    semantic::{ScrollTarget, SemanticAction, SemanticValue},
    text::{CommitKind, TextEdit},
};
use crate::runtime::{semantic::activation_handler, window::HandlerEvent};
use crate::tree::{RuntimeOp, arbiter::InteractionPayload, editor::EditorSession};
use std::collections::VecDeque;

impl AppRuntime {
    pub(super) fn route_semantic(
        &mut self,
        id: WindowId,
        target: TargetGuard,
        action: SemanticAction,
        routed: &mut VecDeque<Routed>,
    ) -> bool {
        let window = &self.windows[&id];
        let tree = &window.tree;
        let Some(node) = target.node().filter(|&node| {
            tree.contains_target(target)
                && tree.is_interactive(node)
                && !tree.is_semantically_decorative(node)
                && !tree.is_semantically_sensitive(node)
        }) else {
            return false;
        };
        match action {
            SemanticAction::Activate => self.activate_guarded(id, target),
            SemanticAction::SetText(text) => {
                if tree.editor(node).is_none() {
                    return false;
                }
                if tree.focus() != Some(node) {
                    self.apply_operation(id, RuntimeOp::SetFocus { node: Some(node), visible: true }, routed);
                }
                let Some(session) = EditorSession::active(&self.windows[&id].tree).filter(|session| session.id().node == node) else {
                    return false;
                };
                let end = text.len();
                let event = EditorEvent::Edit {
                    session: session.id(),
                    expected_rev: session.editor().document_rev(),
                    edit: TextEdit::Commit { text, selection: (end, end), kind: CommitKind::Other },
                };
                self.route_editor(id, event, routed)
            }
            SemanticAction::ScrollTo(position) => {
                if tree.scroll(node).is_none() {
                    return false;
                }
                let offset = match position {
                    ScrollTarget::Start => Vec2::default(),
                    ScrollTarget::End => {
                        let Some(range) = window.engine.scroll_range(node) else { return false };
                        range.max
                    }
                    ScrollTarget::Offset(offset) if offset.x.is_finite() && offset.y.is_finite() => offset,
                    ScrollTarget::Offset(_) => return false,
                };
                let scope = window.scope;
                self.write(scope, id).scroll_to(node, offset);
                true
            }
            SemanticAction::Select(values) => self.invoke_semantic(
                id,
                node,
                "select",
                Some(&SemanticValue::Array(values.into_iter().map(SemanticValue::String).collect())),
            ),
            SemanticAction::Invoke { command, args } => self.invoke_semantic(id, node, &command, args.as_ref()),
        }
    }

    pub(super) fn activate_guarded(&mut self, id: WindowId, target: TargetGuard) -> bool {
        let window = &self.windows[&id];
        let tree = &window.tree;
        let Some(node) = target.node().filter(|&node| tree.contains_target(target) && tree.is_interactive(node) && !tree.is_busy(node))
        else {
            return false;
        };
        if tree.link(node).is_some() {
            return self.deliver_link(id, node, LinkEventKind::Press, Modifiers::empty());
        }
        let Some((kind, handler)) = activation_handler(tree, node) else { return false };
        if window.handlers.get(&handler).is_none_or(|entry| !self.world.is_scope_alive(entry.scope)) {
            return false;
        }
        self.invoke(id, handler, HandlerEvent::Interaction { target, kind, payload: InteractionPayload::None, local_pos: None });
        true
    }

    fn invoke_semantic(&mut self, id: WindowId, node: NodeId, command: &str, args: Option<&SemanticValue>) -> bool {
        let window = &self.windows[&id];
        let Some(action) = window.agent_semantics.get(&node).and_then(|slot| slot.actions.iter().find(|action| action.name == command))
        else {
            return false;
        };
        let Some(scope) = action.scope.filter(|&scope| self.world.is_scope_alive(scope)) else {
            return false;
        };
        (action.invoke)(&mut window.write(&mut self.world, scope, self.tasks.spawner(), &mut self.commands), args)
    }
}
