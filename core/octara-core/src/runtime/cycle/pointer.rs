//! Route interaction decisions and maintain pointer, focus, hover, and tooltip state.

use super::{AppRuntime, Routed};
use crate::model::geometry::Point;
use crate::model::identity::WindowId;
use crate::model::input::{
    ContextMenuEvent, ContextMenuItem, CopyFormat, EditorEvent, InputTimestamps, InteractionEvent, KeyEvent, LinkEvent, LinkEventKind,
    Modifiers, PointerKind,
};
use crate::model::style::State;
use crate::runtime::app::HostCommand;
use crate::runtime::window::{HandlerEvent, HandlerOutcome, WindowRuntime};
use crate::tree::arbiter::{
    FocusHandoff, GestureIntent, HandlerIntent, InteractionContext, InteractionDecision, InteractionIntent, InteractionPayload,
    PointerGeometry, focus_leave,
};
use crate::tree::editor::EditorSession;
use crate::tree::tables::{HandlerId, HandlerKind};
use crate::tree::{NodeId, RuntimeOp};
use std::collections::VecDeque;
use std::time::Duration;

impl AppRuntime {
    pub(super) fn route_interaction(
        &mut self,
        id: WindowId,
        event: InteractionEvent,
        time: InputTimestamps,
        routed: &mut VecDeque<Routed>,
    ) -> bool {
        match event {
            InteractionEvent::Wheel { pos, delta, phase, .. } => self.scroll_wheel(id, pos, delta, phase, time),
            InteractionEvent::BackGesture { id: token, phase } => self.back_gesture(id, token, phase),
            InteractionEvent::Gesture(event) => {
                let window = self.windows.get_mut(&id).expect("known window");
                let intent = window.arbiter.gesture(&window.tree, event, |pos| {
                    window.settled?;
                    window.engine.hit_test(&window.tree, pos).map(|target| target.hit)
                });
                intent.is_some_and(|intent| self.deliver_gesture(id, intent))
            }
            event => {
                if let InteractionEvent::WindowActive(active) = event {
                    self.apply_operation(id, RuntimeOp::SetWindowActive(active), routed);
                    let window = self.windows.get_mut(&id).expect("known window");
                    crate::runtime::with_animation(crate::model::motion::Animation::fade(0.16), || {
                        self.world.write(window.scope, Some(id)).set_if_changed(window.env.appears_active, active);
                    });
                    if window.arbiter.is_active() != active {
                        window.engine.set_window_active(active);
                        window.force_project = true;
                    }
                    if active {
                        self.menu_window = Some(id);
                    } else {
                        window.back = None;
                    }
                }
                if let InteractionEvent::Key(key) = event
                    && key.requests_context_menu()
                    && let Some(node) = self.windows[&id].tree.focus()
                    && self.windows[&id].tree.editor(node).is_none()
                    && self.context_menu(id, node, None)
                {
                    return true;
                }
                if let InteractionEvent::Key(key) = event
                    && let Some(session) = EditorSession::active(&self.windows[&id].tree)
                {
                    if session.editor().composition().is_some() {
                        return false;
                    }
                    let event = EditorEvent::KeyIntercept { session: session.id(), expected_rev: session.editor().document_rev(), key };
                    return self.route_editor(id, event, routed) || self.editor_key_default(id, key, routed);
                }
                if let InteractionEvent::Key(key) = event
                    && self.route_transfer_key(id, key, routed)
                {
                    return true;
                }
                if let InteractionEvent::Key(key) = event
                    && (self.windows[&id]
                        .tree
                        .focus()
                        .is_some_and(|focus| self.invoke_node(id, focus, HandlerKind::Key, HandlerEvent::Key(key)).consumed)
                        || self.invoke_shortcut(id, key))
                {
                    return true;
                }
                if let InteractionEvent::Key(key) = event
                    && self.document_key_default(id, key, routed)
                {
                    return true;
                }
                let now = time.last;
                let window = self.windows.get_mut(&id).expect("known window");
                match event {
                    InteractionEvent::PointerMove { pos, .. } => {
                        let (previous, current) = window.pointer_motion.unwrap_or((pos, pos));
                        window.pointer_motion = Some(if current == pos { (previous, current) } else { (current, pos) });
                    }
                    InteractionEvent::PointerLeave | InteractionEvent::PointerCancel { .. } | InteractionEvent::WindowActive(false) => {
                        window.pointer_motion = None;
                    }
                    _ => {}
                }
                if matches!(event, InteractionEvent::PointerDown { kind: PointerKind::Touch, .. }) {
                    window.stop_touch_coast();
                }
                let hit = match event {
                    InteractionEvent::PointerMove { pos, .. } => window.engine.hit_test(&window.tree, pos).map(|target| target.hit),
                    InteractionEvent::PointerUp { target, .. } => target.map(|target| target.hit),
                    _ => None,
                };
                let scrollbar = match event {
                    InteractionEvent::PointerDown { kind, pos, .. } if kind != PointerKind::Touch => {
                        window.engine.scrollbar_hit(&window.tree, pos)
                    }
                    InteractionEvent::PointerMove { pos, .. } | InteractionEvent::PointerUp { pos, .. } => {
                        window.engine.scrollbar_hit(&window.tree, pos)
                    }
                    _ => None,
                };
                match event {
                    InteractionEvent::PointerDown { .. } | InteractionEvent::PointerMove { .. } | InteractionEvent::PointerUp { .. } => {
                        window.scrollbar_hovered = scrollbar.map(|hit| hit.key);
                    }
                    InteractionEvent::PointerLeave | InteractionEvent::PointerCancel { .. } | InteractionEvent::WindowActive(false) => {
                        window.scrollbar_hovered = None;
                    }
                    _ => {}
                }
                let bounds = |node| window.engine.interaction_bounds(&window.tree, node);
                let context = InteractionContext {
                    now,
                    keyboard_open: window.keyboard_open,
                    pointer: Some(PointerGeometry { hit, bounds: &bounds }),
                    text_selection: !window.engine.platform_text_selection(),
                    platform_drag_out: window.engine.platform_drag_out(),
                    scrollbar,
                };
                let mut decision = window.arbiter.handle(&window.tree, event, context);
                if matches!(event, InteractionEvent::PointerDown { .. } | InteractionEvent::PointerMove { .. }) {
                    let mode = if window.arbiter.touch_mode() || window.options.touch {
                        crate::runtime::InputMode::Touch
                    } else {
                        crate::runtime::InputMode::Pointer
                    };
                    self.world.write(window.scope, Some(id)).set_if_changed(window.env.input_mode, mode);
                    let touch = mode == crate::runtime::InputMode::Touch;
                    if window.tree.touch_input() != touch {
                        decision.operations.push(RuntimeOp::SetInputMode { touch: window.arbiter.touch_mode() });
                    }
                    if mode == crate::runtime::InputMode::Touch {
                        window.tooltip.dismiss();
                    }
                }
                if let InteractionEvent::PointerMove { pos, .. } = event {
                    decision.operations.extend(window.arbiter.update_hover(&window.tree, hit).operations);
                    if scrollbar.is_none() && window.arbiter.pointer_hover_active() {
                        window.tooltip.pointer_moved(pos, window.tree.front_modal());
                    } else {
                        window.tooltip.dismiss();
                    }
                } else if matches!(event, InteractionEvent::PointerLeave) {
                    decision.operations.extend(window.arbiter.update_hover(&window.tree, None).operations);
                }
                let dragging = window.arbiter.dragged_scrollbar().is_some();
                self.offer_decision(id, decision, routed) || dragging
            }
        }
    }

    pub(super) fn route_transfer_key(&mut self, id: WindowId, key: KeyEvent, routed: &mut VecDeque<Routed>) -> bool {
        let window = self.windows.get_mut(&id).expect("known window");
        let Some(decision) = window.arbiter.transfer_key(&window.tree, key) else { return false };
        self.offer_decision(id, decision, routed);
        true
    }

    pub(super) fn offer_decision(&mut self, id: WindowId, decision: InteractionDecision, routed: &mut VecDeque<Routed>) -> bool {
        let pending = !decision.operations.is_empty() || !decision.intents.is_empty();
        for op in decision.operations {
            self.apply_operation(id, op, routed);
        }
        routed.extend(decision.intents.into_iter().map(|intent| Routed::Intent(id, intent)));
        pending
    }

    pub(super) fn route_intent(&mut self, id: WindowId, intent: InteractionIntent, routed: &mut VecDeque<Routed>) -> bool {
        let Some(window) = self.windows.get_mut(&id) else { return false };
        match intent {
            InteractionIntent::Invoke(intent) => self.invoke_intent(id, intent).consumed,
            InteractionIntent::Gesture(intent) => self.deliver_gesture(id, intent),
            InteractionIntent::Focus(intent) => {
                if let Some(op) = intent.resolve(&window.tree) {
                    self.apply_operation_with_pointer(id, op, Some(intent), routed);
                    true
                } else {
                    false
                }
            }
            InteractionIntent::Activate(intent) => {
                let handlers = window.arbiter.resolve_activation(&window.tree, intent);
                let delivered = !handlers.is_empty();
                for handler in handlers {
                    self.invoke_intent(id, handler);
                }
                delivered
            }
            InteractionIntent::TextPointer(intent) => self.route_text_pointer(id, intent, routed),
            InteractionIntent::Scrollbar(scroll) => self.route_scrollbar(id, scroll),
            InteractionIntent::TouchScroll(scroll) => self.route_touch_scroll(id, scroll, routed),
            InteractionIntent::WindowDrag { target, maximize } => {
                if !window.tree.contains_target(target) || !target.node().is_some_and(|node| window.tree.is_interactive(node)) {
                    return false;
                }
                self.staged_host.push(if maximize {
                    HostCommand::ToggleMaximizeWindow { window: id }
                } else {
                    HostCommand::StartWindowDrag { window: id }
                });
                true
            }
        }
    }

    pub(super) fn invoke_intent(&mut self, id: WindowId, intent: HandlerIntent) -> HandlerOutcome {
        let Some(window) = self.windows.get(&id) else { return HandlerOutcome::default() };
        let position = match &intent.payload {
            InteractionPayload::Press { pos, .. } => Some(*pos),
            InteractionPayload::Drag(drag) => Some(drag.pos),
            _ => None,
        };
        if let Some(link) = intent.resolve_link(&window.tree) {
            let kind = if intent.kind == HandlerKind::SecondaryPress { LinkEventKind::SecondaryPress } else { LinkEventKind::Press };
            let modifiers = match &intent.payload {
                InteractionPayload::Press { modifiers, .. } => *modifiers,
                _ => Modifiers::empty(),
            };
            if self.deliver_link(id, link, kind, modifiers) || kind == LinkEventKind::Press {
                return HandlerOutcome { consumed: true, ..Default::default() };
            }
        }
        let window = &self.windows[&id];
        if let Some(handler) = intent.resolve(&window.tree) {
            let local_pos = position.and_then(|pos| window.engine.interaction_local_point(&window.tree, intent.target.node()?, pos));
            return self.invoke(
                id,
                handler,
                HandlerEvent::Interaction { target: intent.target, kind: intent.kind, payload: intent.payload, local_pos },
            );
        }
        let mut consumed = false;
        if intent.kind == HandlerKind::SecondaryPress
            && window.tree.contains_target(intent.target)
            && let Some(node) = intent.target.node().filter(|&node| window.tree.is_interactive(node) && !window.tree.is_busy(node))
        {
            consumed = self.context_menu(id, node, position);
            if !consumed {
                let window = &self.windows[&id];
                let parent = window.tree.logical_parent(node);
                let receiver = std::iter::successors(parent, |&node| window.tree.logical_parent(node))
                    .find(|&node| window.tree.handler(node, HandlerKind::SecondaryPress).is_some() && window.tree.is_interactive(node));
                if let Some(receiver) = receiver {
                    let target = window.tree.guard(receiver);
                    let local_pos = position.and_then(|pos| window.engine.interaction_local_point(&window.tree, receiver, pos));
                    return self.invoke_node(
                        id,
                        receiver,
                        HandlerKind::SecondaryPress,
                        HandlerEvent::Interaction { target, kind: HandlerKind::SecondaryPress, payload: intent.payload, local_pos },
                    );
                }
            }
        }
        HandlerOutcome { consumed, ..Default::default() }
    }

    fn deliver_gesture(&mut self, id: WindowId, intent: GestureIntent) -> bool {
        let handlers = intent.handlers(&self.windows[&id].tree).collect::<smallvec::SmallVec<[HandlerId; 2]>>();
        handlers.into_iter().any(|handler| self.invoke(id, handler, HandlerEvent::Gesture(&intent.event)).consumed)
    }

    pub(super) fn deliver_link(&mut self, id: WindowId, node: NodeId, kind: LinkEventKind, modifiers: Modifiers) -> bool {
        let window = &self.windows[&id];
        let tree = &window.tree;
        let Some(link) = tree.link(node) else { return false };
        let handlers = std::iter::successors(Some(node), |&node| tree.logical_parent(node))
            .filter_map(|node| tree.handler(node, HandlerKind::Link))
            .collect::<smallvec::SmallVec<[HandlerId; 2]>>();
        let navigation = (kind == LinkEventKind::Press).then(|| link.navigation_href().map(str::to_owned)).flatten();
        let handled = if handlers.is_empty() {
            false
        } else {
            let text = tree
                .physical_parent(node)
                .and_then(|parent| tree.text(parent))
                .and_then(|text| text.text.get(link.range.clone()))
                .unwrap_or_default();
            let event = LinkEvent {
                href: link.href.clone(),
                text: text.into(),
                kind,
                modifiers,
                rect: window.engine.interaction_bounds(&window.tree, node).unwrap_or_default(),
            };
            handlers.into_iter().any(|handler| self.invoke(id, handler, HandlerEvent::Link(&event)).consumed)
        };
        if !handled && let Some(url) = navigation {
            self.staged_host.push(HostCommand::OpenUrl { url });
        }
        handled || kind == LinkEventKind::Press
    }

    pub(super) fn context_menu(&mut self, id: WindowId, target: NodeId, position: Option<Point>) -> bool {
        let window = &self.windows[&id];
        let tree = &window.tree;
        let Some(handler) = std::iter::successors(Some(target), |&node| tree.logical_parent(node))
            .filter(|&node| tree.is_interactive(node))
            .find_map(|node| tree.handler(node, HandlerKind::ContextMenu))
        else {
            return false;
        };
        let mut items = Vec::new();
        let region = tree.region_of(target);
        if let Some(node) = region {
            for format in window.copy_formats(&self.world, node) {
                if let Some(text) = window.copy_selection_as(&mut self.world, node, Some(&format)).filter(|text| !text.is_empty()) {
                    items.push(ContextMenuItem::Copy { format, text });
                }
            }
        }
        if let Some(text) = tree.editor(target).and_then(|editor| editor.clipboard_text()) {
            items.push(ContextMenuItem::Copy { format: CopyFormat::Plain, text: text.to_owned() });
        }
        if let Some(link) = tree.link(target) {
            items.push(ContextMenuItem::CopyLink(link.href.clone()));
            if let Some(href) = link.navigation_href() {
                items.push(ContextMenuItem::OpenLink(href.into()));
            }
        }
        let rect = window
            .engine
            .selection_rect(tree, region.unwrap_or(target))
            .or_else(|| window.engine.interaction_bounds(&window.tree, target))
            .unwrap_or_default();
        let event = ContextMenuEvent { target, position, rect, items };
        self.invoke(id, handler, HandlerEvent::ContextMenu(&event)).consumed
    }

    pub(super) fn apply_operation(&mut self, id: WindowId, op: RuntimeOp, routed: &mut VecDeque<Routed>) {
        self.apply_operation_with_pointer(id, op, None, routed);
    }

    fn apply_operation_with_pointer(&mut self, id: WindowId, op: RuntimeOp, pointer: Option<FocusHandoff>, routed: &mut VecDeque<Routed>) {
        if let Some(window) = self.windows.get_mut(&id) {
            let previous = window.tree.focus();
            let sets_focus = matches!(op, RuntimeOp::SetFocus { .. });
            Self::apply_and_note_hover(window, op, routed);
            let next = window.tree.focus();
            if sets_focus
                && previous != next
                && let Some(previous) = previous
            {
                let tree = &window.tree;
                let dismiss = pointer.map_or_else(|| focus_leave(tree, previous, next), |pointer| pointer.focus_leave(tree, previous));
                if let Some(dismiss) = dismiss {
                    routed.push_front(Routed::FocusLeave(id, next, dismiss));
                }
            }
            Self::note_focus(window, previous, routed);
        }
    }

    pub(super) fn apply_and_note_hover(window: &mut WindowRuntime, op: RuntimeOp, routed: &mut VecDeque<Routed>) {
        let hover = if let RuntimeOp::SetState { node, state, on } = &op
            && state.contains(State::HOVER)
            && (window.tree.handler(*node, HandlerKind::Hover).is_some() || window.tree.link(*node).is_some())
            && window.tree.node(*node).is_some_and(|core| core.state.contains(State::HOVER) != *on)
        {
            Some((*node, *on))
        } else {
            None
        };
        window.apply(op);
        if let Some((node, hovered)) = hover {
            routed.push_back(Routed::HoverEvent(window.id, node, hovered));
        }
    }

    pub(super) fn note_focus(window: &WindowRuntime, previous: Option<NodeId>, routed: &mut VecDeque<Routed>) {
        let next = window.tree.focus();
        if previous == next {
            return;
        }
        if let Some(node) = next {
            routed.push_front(Routed::FocusEvent(window.id, node, true));
        }
        if let Some(node) = previous {
            routed.push_front(Routed::FocusEvent(window.id, node, false));
        }
    }

    pub(super) fn update_tooltips(&mut self, now: Duration) {
        for window in self.windows.values_mut() {
            window.engine.set_interaction_time(now);
            let modal = window.tree.front_modal();
            let hovered = window.tooltip.position().and_then(|position| {
                if window.engine.scrollbar_hit(&window.tree, position).is_some() {
                    return None;
                }
                let hit = window.engine.hit_test(&window.tree, position).map(|target| target.hit);
                window.arbiter.hovered_tooltip(&window.tree, hit, modal)
            });
            let hovered = hovered.map(|(node, text)| {
                let group = std::iter::successors(Some(node), |&at| window.tree.logical_parent(at))
                    .find_map(|at| window.tree.style(at)?.authored.group);
                (node, text, group)
            });
            let tooltip = window.tooltip.update(modal, hovered, now);
            self.world.write(window.scope, Some(window.id)).set_if_changed(window.interaction.tooltip, tooltip);
        }
    }
}

impl WindowRuntime {
    /// Update the last pointer location for tooltip work while hover remains on the same branch.
    pub(crate) fn move_pointer_within_hover(&mut self, pos: Point, at: Duration) -> bool {
        if self.settled.is_none() || self.has_pending_work() || !pos.x.is_finite() || !pos.y.is_finite() {
            return false;
        }
        let hit = self.engine.hit_test_at(&self.tree, pos, at).map(|target| target.hit);
        if !self.arbiter.holds_hover(&self.tree, hit)
            || self.engine.scrollbar_hit(&self.tree, pos).map(|hit| hit.key) != self.scrollbar_hovered
        {
            return false;
        }
        if self.scrollbar_hovered.is_none() {
            self.tooltip.pointer_moved(pos, self.tree.front_modal());
        }
        true
    }
}

impl AppRuntime {
    /// A native move that stays on the current hover branch does not start a cycle.
    pub fn move_pointer_within_hover(&mut self, window: WindowId, pos: Point, at: Duration) -> bool {
        self.windows.get_mut(&window).is_some_and(|window| window.move_pointer_within_hover(pos, at))
    }
}
