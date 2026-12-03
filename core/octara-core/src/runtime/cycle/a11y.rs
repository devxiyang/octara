//! Route accessibility actions into retained focus, activation, and selection.

use super::{AppRuntime, Routed};
use crate::model::ask::{ClipboardItem, ServiceRequest};
use crate::model::identity::{TargetGuard, WindowId};
use crate::model::input::{EditorEvent, LinkEventKind, Modifiers};
use crate::model::semantics::A11yAction;
use crate::runtime::window::HandlerEvent;
use crate::tree::RuntimeOp;
use crate::tree::editor::EditorSession;
use crate::tree::tables::HandlerKind;
use std::collections::VecDeque;

impl AppRuntime {
    pub(super) fn route_a11y(&mut self, id: WindowId, target: TargetGuard, action: A11yAction, routed: &mut VecDeque<Routed>) -> bool {
        let window = &self.windows[&id];
        let Some(node) = target.node().filter(|&node| window.tree.contains_target(target) && window.tree.is_interactive(node)) else {
            return false;
        };
        match action {
            A11yAction::Focus => {
                self.apply_operation(id, RuntimeOp::SetFocus { node: Some(node), visible: true }, routed);
                true
            }
            A11yAction::Press => {
                if window.tree.link(node).is_some() {
                    return self.deliver_link(id, node, LinkEventKind::Press, Modifiers::empty());
                }
                let handler = [HandlerKind::Press, HandlerKind::Toggle].into_iter().find_map(|kind| window.tree.handler(node, kind));
                let Some(handler) = handler else { return false };
                let scope = window.handlers.get(&handler).map(|entry| entry.scope);
                if scope.is_none_or(|scope| !self.world.is_scope_alive(scope)) {
                    return false;
                }
                self.invoke(id, handler, HandlerEvent::Accessibility(&action));
                true
            }
            A11yAction::ShowContextMenu if self.context_menu(id, node, None) => true,
            A11yAction::SetTextSelection { anchor, focus } => {
                if self.invoke_node(id, node, HandlerKind::Accessibility, HandlerEvent::Accessibility(&action)).consumed {
                    return true;
                }
                let tree = &self.windows[&id].tree;
                if let Some(session) = EditorSession::active(tree)
                    && [node, anchor.node, focus.node].into_iter().all(|target| target == session.id().node)
                {
                    let event = EditorEvent::Select {
                        session: session.id(),
                        expected_rev: session.editor().document_rev(),
                        selection: (anchor.offset, focus.offset),
                    };
                    return self.route_editor(id, event, routed);
                }
                let selection = [(anchor.node, anchor.offset), (focus.node, focus.offset)];
                if !tree.valid_doc_selection(node, selection) {
                    return false;
                }
                self.set_document_selection(id, node, selection, routed);
                true
            }
            A11yAction::CopyTextSelection => {
                let window = &self.windows[&id];
                let text = match window.tree.editor(node) {
                    Some(editor) => editor.clipboard_text().map(str::to_owned),
                    None => window.copy_selection(&mut self.world, node),
                };
                let Some(text) = text else { return false };
                let scope = window.scope;
                self.write(scope, id).request_service(ServiceRequest::WriteClipboard { items: vec![ClipboardItem::Text(text)] }, |_, _| {});
                true
            }
            _ => self.invoke_node(id, node, HandlerKind::Accessibility, HandlerEvent::Accessibility(&action)).consumed,
        }
    }
}
