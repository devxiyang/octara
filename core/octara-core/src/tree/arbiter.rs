//! One guarded pointer contact state machine for all hosts.

mod contact;
mod gesture;
mod hover;
mod intents;
mod scrollbar;
mod text;
mod transfer;

pub use gesture::GestureIntent;
use gesture::{ContactGesture, HardwareGestures};
use hover::Hover;
use intents::ActivationKind;
pub use intents::{
    ActivationIntent, Drag, DragPhase, FocusHandoff, HandlerIntent, InteractionContext, InteractionDecision, InteractionIntent,
    InteractionPayload, TouchScrollIntent, TouchScrollPhase, TouchScrollStage, Tuning, focus_leave,
};
use scrollbar::ScrollbarCapture;
pub use scrollbar::{ScrollbarAxis, ScrollbarHit, ScrollbarKey, ScrollbarPart, ScrollbarPhase, ScrollbarScroll};
use std::time::Duration;
use text::{TextContact, TextPress};
pub use text::{TextPointerIntent, TextPointerTarget};
pub use transfer::PointerGeometry;
use transfer::Transfer;

use crate::model::{
    geometry::{Point, Vec2},
    identity::{NodeId, TargetGuard},
    input::{Button, ContactTarget, DropEvent, DropHover, InteractionEvent, Key, Modifiers, PointerId, PointerKind},
    motion::VelocityTracker,
    semantic::SemanticRole,
    style::State,
};

use crate::tree::{HandlerId, HandlerKind, NodeFlags, NodeKind, RuntimeOp, Tree, focus::Arrow};

#[derive(Clone, Copy)]
enum ContactMode {
    Pressed,
    Dragging(TargetGuard),
    Transferring(TargetGuard),
    Scrolling(TargetGuard),
    Selecting,
    Spent,
}

struct Contact {
    id: PointerId,
    kind: PointerKind,
    button: Button,
    target: ContactTarget,
    activation_blocked: bool,
    pressed_feedback: Option<NodeId>,
    deferred_dismissal: Option<TargetGuard>,
    deferred_editor: Option<TargetGuard>,
    text: Option<TextContact>,
    extends_link_selection: bool,
    outside_modal: bool,
    down: Point,
    at: Point,
    started_at: Duration,
    velocity: Option<VelocityTracker>,
    mode: ContactMode,
    gesture: Option<ContactGesture>,
}

impl Contact {
    fn clear_press(&self, decision: &mut InteractionDecision) {
        if self.button == Button::Primary && matches!(self.mode, ContactMode::Pressed) && !self.activation_blocked {
            for node in self.target.action.and_then(TargetGuard::node).into_iter().chain(self.pressed_feedback) {
                decision.state(node, State::PRESSED, false);
            }
        }
    }

    fn drag(&self, tree: &Tree, decision: &mut InteractionDecision, target: TargetGuard, phase: DragPhase, velocity: Vec2) {
        decision.invoke(
            tree,
            target,
            HandlerKind::Drag,
            InteractionPayload::Drag(Drag { phase, pos: self.at, displacement: displacement(self.at, self.down), velocity }),
        );
    }

    fn scroll(&self, decision: &mut InteractionDecision, target: TargetGuard, phase: TouchScrollPhase, delta: Vec2, at: Duration) {
        decision.intents.push(InteractionIntent::TouchScroll(TouchScrollIntent { target, contact: self.id, phase, delta, at }));
    }

    fn is_current(&self, tree: &Tree, modal: Option<NodeId>) -> bool {
        match self.mode {
            ContactMode::Selecting => self.text.is_some_and(|text| text.target.resolve(tree).is_some()),
            ContactMode::Dragging(target) | ContactMode::Scrolling(target) | ContactMode::Transferring(target) => {
                guarded_node(tree, target, modal).is_some()
            }
            _ => {
                let hit_scope = if self.outside_modal { None } else { modal };
                scoped_hit(tree, self.target.hit, hit_scope).is_some() && scoped_action(tree, self.target.action, modal).is_some()
            }
        }
    }
}

#[derive(Clone, Copy)]
struct LastPress {
    target: TargetGuard,
    kind: PointerKind,
    pos: Point,
    now: Duration,
    count: u32,
}

pub struct InteractionArbiter {
    tuning: Tuning,
    contact: Option<Contact>,
    scrollbar: Option<ScrollbarCapture>,
    transfer: Option<Transfer>,
    last_press: Option<LastPress>,
    last_text_press: Option<TextPress>,
    last_tap: Option<LastPress>,
    hardware_gestures: HardwareGestures,
    window_drag_press: Option<(PointerId, LastPress)>,
    hover: Hover,
    active: bool,
    touch_mode: bool,
}

impl Default for InteractionArbiter {
    fn default() -> Self {
        Self::new(Tuning::default())
    }
}

impl InteractionArbiter {
    pub fn new(tuning: Tuning) -> Self {
        Self {
            tuning,
            contact: None,
            scrollbar: None,
            transfer: None,
            last_press: None,
            last_text_press: None,
            last_tap: None,
            hardware_gestures: HardwareGestures::default(),
            window_drag_press: None,
            hover: Hover::default(),
            active: true,
            touch_mode: false,
        }
    }

    pub fn dragged_scrollbar(&self) -> Option<ScrollbarKey> {
        self.scrollbar.filter(|capture| capture.thumb).map(|capture| capture.key)
    }

    /// Whether this move can start a system drag that needs the native input event.
    pub fn will_start_drag_out(&self, tree: &Tree, id: PointerId, pos: Point) -> bool {
        self.active
            && self.scrollbar.is_none()
            && self.contact.as_ref().is_some_and(|contact| {
                contact.id == id
                    && finite(pos)
                    && pos != contact.at
                    && distance(contact.down, pos) > self.slop(contact.kind)
                    && contact.is_current(tree, tree.front_modal())
                    && Self::drag_out_source(tree, contact).is_some()
            })
    }

    pub fn pointer_hover_active(&self) -> bool {
        self.active && !self.touch_mode
    }

    pub fn touch_mode(&self) -> bool {
        self.touch_mode
    }

    pub fn window_moved(&mut self) {
        self.window_drag_press = None;
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// The live contact target that must stay resident until the gesture ends.
    pub fn captured_node(&self) -> Option<NodeId> {
        let contact = self.contact.as_ref()?;
        match contact.mode {
            ContactMode::Pressed => contact.target.action.unwrap_or(contact.target.hit).node(),
            ContactMode::Selecting => contact.text.and_then(|text| text.target.guard().node()),
            ContactMode::Dragging(target) | ContactMode::Scrolling(target) | ContactMode::Transferring(target) => target.node(),
            ContactMode::Spent => contact.gesture.and(contact.target.hit.node()),
        }
    }

    /// Clear captures that have been retired, hidden, disabled, or blocked.
    pub fn reconcile(&mut self, tree: &Tree, now: Duration) -> InteractionDecision {
        let mut decision = InteractionDecision::default();
        let modal = tree.front_modal();
        self.hardware_gestures.reconcile(tree, modal);
        let ended = |press: LastPress| guarded_node(tree, press.target, modal).is_none_or(|node| tree.is_busy(node));
        if self.last_tap.is_some_and(ended) {
            self.last_tap = None;
        }
        if self.last_press.is_some_and(ended) {
            self.last_press = None;
        }
        self.hover.reconcile(tree, modal, &mut decision);
        self.validate_transfer(tree, &mut decision);
        if let Some(capture) = self.scrollbar.filter(|capture| capture.resolve(tree).is_none()) {
            capture.cancel(&mut decision);
            self.scrollbar = None;
        }
        if self.contact.as_ref().is_some_and(|contact| !contact.is_current(tree, modal)) {
            self.cancel(tree, &mut decision, now);
        } else if let Some(contact) = &mut self.contact
            && !contact.activation_blocked
            && contact.target.hit.node().is_some_and(|hit| tree.is_busy(hit))
        {
            contact.clear_press(&mut decision);
            contact.cancel_gesture(&mut decision);
            contact.activation_blocked = true;
        }
        decision
    }

    pub fn handle(&mut self, tree: &Tree, event: InteractionEvent, context: InteractionContext<'_>) -> InteractionDecision {
        let mut decision = self.reconcile(tree, context.now);
        if let InteractionEvent::WindowActive(active) = event {
            self.active = active;
            if !active {
                self.hardware_gestures = HardwareGestures::default();
                self.cancel(tree, &mut decision, context.now);
                decision.operations.extend(self.update_hover(tree, None).operations);
            }
            return decision;
        }
        if !self.active {
            return decision;
        }
        match event {
            InteractionEvent::PointerDown { kind, .. } => {
                self.touch_mode = kind == PointerKind::Touch;
                if self.touch_mode {
                    decision.operations.extend(self.update_hover(tree, None).operations);
                }
            }
            InteractionEvent::PointerMove { .. } if self.contact.is_none() && !tree.touch_profile() => {
                self.touch_mode = false;
            }
            _ => {}
        }
        if let Some(capture) = self.scrollbar
            && capture.handle(event, &mut self.scrollbar, &mut decision)
        {
            return decision;
        }
        if let InteractionEvent::PointerDown { id, kind, button: Button::Primary, pos, .. } = event
            && kind != PointerKind::Touch
            && self.contact.is_none()
            && self.scrollbar.is_none()
            && let Some(hit) = context.scrollbar
            && scrollbar::scrollbar_target(tree, hit.key.node)
        {
            self.end_transfer(tree, &mut decision, None);
            self.last_press = None;
            self.last_text_press = None;
            self.last_tap = None;
            self.window_drag_press = None;
            self.scrollbar = Some(ScrollbarCapture::begin(tree, id, pos, hit, &mut decision));
            return decision;
        }

        match event {
            InteractionEvent::PointerDown { id, kind, target, pos, button, mods } => {
                if self.contact.is_none() {
                    self.end_transfer(tree, &mut decision, None);
                }
                let contact = Contact {
                    id,
                    kind,
                    button,
                    target,
                    activation_blocked: false,
                    pressed_feedback: None,
                    deferred_dismissal: None,
                    deferred_editor: None,
                    text: None,
                    extends_link_selection: false,
                    outside_modal: false,
                    down: pos,
                    at: pos,
                    started_at: context.now,
                    velocity: None,
                    mode: ContactMode::Pressed,
                    gesture: None,
                };
                self.down(tree, &mut decision, contact, mods, context);
            }
            InteractionEvent::PointerMove { id, pos, .. } if finite(pos) => {
                if self.window_drag_press.is_some_and(|(pointer, press)| pointer == id && distance(press.pos, pos) > self.slop(press.kind))
                {
                    self.window_drag_press = None;
                }
                if let Some(mut contact) = self.contact.take_if(|contact| contact.id == id) {
                    let previous = contact.at;
                    self.moved(tree, &mut decision, &mut contact, pos, context);
                    self.move_contact_gesture(&mut decision, &mut contact, previous);
                    self.contact = Some(contact);
                    self.pointer_transfer(tree, &mut decision, id, pos, context.pointer);
                }
            }
            InteractionEvent::DragStart { target, contact } if context.platform_drag_out => {
                if let Some(hit) = guarded_node(tree, target, tree.front_modal())
                    && let Some(source) = tree.drag_out_source(hit)
                {
                    decision.invoke(tree, tree.guard(source), HandlerKind::DragStart, InteractionPayload::DragOut { contact });
                }
            }
            InteractionEvent::PointerUp { id, target, pos, mods } => {
                if self.window_drag_press.is_some_and(|(pointer, press)| pointer == id && distance(press.pos, pos) > self.slop(press.kind))
                {
                    self.window_drag_press = None;
                }
                if !finite(pos) {
                    if self.contact.as_ref().is_some_and(|contact| contact.id == id) {
                        self.cancel(tree, &mut decision, context.now);
                    }
                } else if let Some(mut contact) = self.contact.take_if(|contact| contact.id == id) {
                    if matches!(contact.mode, ContactMode::Transferring(_)) {
                        self.pointer_transfer(tree, &mut decision, id, pos, context.pointer);
                        self.end_transfer(tree, &mut decision, Some(mods));
                        return decision;
                    }
                    match contact.mode {
                        ContactMode::Pressed if contact.text.is_some() && contact.kind != PointerKind::Touch => {
                            self.moved(tree, &mut decision, &mut contact, pos, context);
                        }
                        ContactMode::Pressed if distance(contact.down, pos) > self.slop(contact.kind) => {
                            self.last_press = None;
                            self.last_text_press = None;
                            contact.clear_press(&mut decision);
                            contact.mode = ContactMode::Spent;
                        }
                        ContactMode::Dragging(_) | ContactMode::Scrolling(_) | ContactMode::Selecting => {
                            self.moved(tree, &mut decision, &mut contact, pos, context);
                        }
                        _ => contact.at = pos,
                    }
                    self.up(tree, &mut decision, &mut contact, target, mods, context.now);
                    self.finish_contact_gesture(tree, &mut decision, &contact, target, pos, context.now);
                }
            }
            InteractionEvent::PointerCancel { id } => {
                if self.window_drag_press.is_some_and(|(pointer, _)| pointer == id) {
                    self.window_drag_press = None;
                }
                if self.contact.as_ref().is_some_and(|contact| contact.id == id) {
                    self.cancel(tree, &mut decision, context.now);
                }
            }
            InteractionEvent::PointerLeave => self.clear_receiver(tree, &mut decision),
            InteractionEvent::Key(key) => {
                if let Some(transfer) = self.transfer_key(tree, key) {
                    decision.operations.extend(transfer.operations);
                    decision.intents.extend(transfer.intents);
                } else {
                    self.key(tree, &mut decision, key.key, key.modifiers);
                }
            }
            _ => {}
        }
        decision
    }

    fn key(&self, tree: &Tree, decision: &mut InteractionDecision, key: Key, modifiers: Modifiers) {
        if key == Key::Escape && modifiers.is_empty() {
            if let Some(layer) = tree.front_layer(tree.front_modal(), |node, policy| {
                policy.dismiss_on_escape && tree.handler(node, HandlerKind::Dismiss).is_some()
            }) {
                decision.dismiss(tree, layer);
            }
            return;
        }
        if key == Key::Tab && (modifiers - Modifiers::SHIFT).is_empty() {
            if let Some(node) = tree.tab_target(!modifiers.contains(Modifiers::SHIFT)) {
                decision.operations.push(RuntimeOp::SetFocus { node: Some(node), visible: true });
            }
            return;
        }
        let Some(focused) = tree.focus().filter(|&node| tree.editor(node).is_none() && modifiers.is_empty()) else { return };
        if matches!(key, Key::Enter | Key::Space) {
            if key == Key::Space && tree.link(focused).is_some() {
                return;
            }
            let target = tree.guard(focused);
            decision.invoke(tree, target, HandlerKind::Press, InteractionPayload::None);
            decision.invoke(tree, target, HandlerKind::Toggle, InteractionPayload::None);
            return;
        }
        let arrow = match key {
            Key::Up => Arrow::Up,
            Key::Down => Arrow::Down,
            Key::Left => Arrow::Left,
            Key::Right => Arrow::Right,
            Key::Home => Arrow::Home,
            Key::End => Arrow::End,
            _ => return,
        };
        if let Some(node) = tree.group_step(focused, arrow) {
            decision.operations.push(RuntimeOp::SetFocus { node: Some(node), visible: true });
            if let Some(group) = tree.group_activation(focused, node) {
                let target = tree.guard(node);
                decision.intents.push(InteractionIntent::Activate(ActivationIntent {
                    hit: target,
                    action: target,
                    kind: ActivationKind::FocusGroup { group: tree.guard(group) },
                    extends_link_selection: false,
                }));
            }
        }
    }

    /// Finalize a qualified release against the settled tree. The previous action
    /// allocation is checked again before handlers are obtained.
    pub fn resolve_activation(&mut self, tree: &Tree, activation: ActivationIntent) -> Vec<HandlerIntent> {
        let modal = tree.front_modal();
        let Some(node) = guarded_node(tree, activation.action, modal).filter(|&node| {
            !tree.is_busy(node) && scoped_hit(tree, activation.hit, modal).is_some_and(|hit| hit.is_none_or(|hit| !tree.is_busy(hit)))
        }) else {
            self.last_press = None;
            return Vec::new();
        };
        let intentions = |kinds: &[HandlerKind], payload: InteractionPayload| {
            kinds
                .iter()
                .filter_map(|&kind| handler_intent(tree, activation.action, kind, payload.clone()))
                .filter(|intent| !(activation.extends_link_selection && intent.kind == HandlerKind::Press && intent.handler.is_none()))
                .collect()
        };
        match activation.kind {
            ActivationKind::FocusGroup { group } => {
                if group.node().is_some_and(|group| tree.focus_group_of(node) == Some(group))
                    && tree.contains_target(group)
                    && tree.focus() == Some(node)
                {
                    intentions(&[HandlerKind::Press, HandlerKind::Toggle], InteractionPayload::None)
                } else {
                    Vec::new()
                }
            }
            ActivationKind::Pointer { button: Button::Primary, kind, pos, modifiers, now } => {
                let count = self.tuning.record_press(&mut self.last_press, activation.action, kind, pos, now);
                let kinds = [HandlerKind::Press, HandlerKind::Toggle, HandlerKind::DoublePress];
                intentions(&kinds[..if count == 2 { 3 } else { 2 }], InteractionPayload::Press { pos, modifiers })
            }
            ActivationKind::Pointer { button: Button::Secondary, pos, modifiers, .. } => {
                self.last_press = None;
                intentions(&[HandlerKind::SecondaryPress], InteractionPayload::Press { pos, modifiers })
            }
            ActivationKind::Pointer { .. } => Vec::new(),
        }
    }
}

fn finite(pos: Point) -> bool {
    pos.x.is_finite() && pos.y.is_finite()
}

fn displacement(to: Point, from: Point) -> Vec2 {
    Vec2::new(to.x - from.x, to.y - from.y)
}

fn distance(from: Point, to: Point) -> f32 {
    let delta = displacement(to, from);
    delta.x.hypot(delta.y)
}

fn guarded_node(tree: &Tree, guard: TargetGuard, modal: Option<NodeId>) -> Option<NodeId> {
    guard.node().filter(|&node| tree.contains_target(guard) && tree.interactive_in(node, modal))
}

fn window_drag_region(tree: &Tree, hit: NodeId, modal: Option<NodeId>) -> Option<NodeId> {
    let mut region = None;
    for node in std::iter::successors(Some(hit), |&node| tree.physical_parent(node)) {
        let core = tree.node(node)?;
        if region.is_none() && core.flags.contains(NodeFlags::WINDOW_DRAG_REGION) && tree.interactive_in(node, modal) {
            region = Some(node);
        }
        if core.flags.contains(NodeFlags::FOCUSABLE)
            || matches!(core.kind, NodeKind::TextInput | NodeKind::Link | NodeKind::Native)
            || tree.semantics(node).is_some_and(|semantics| matches!(semantics.role, Some(SemanticRole::Button | SemanticRole::Link)))
            || tree.handlers(node).any(|(kind, _)| {
                matches!(
                    kind,
                    HandlerKind::Press
                        | HandlerKind::Toggle
                        | HandlerKind::SecondaryPress
                        | HandlerKind::DoublePress
                        | HandlerKind::Drag
                        | HandlerKind::DragStart
                )
            })
            || tree.drag_drop(node).is_some_and(|drag| drag.source.is_some() || drag.target.is_some())
        {
            return None;
        }
    }
    region
}

fn scoped_hit(tree: &Tree, hit: TargetGuard, modal: Option<NodeId>) -> Option<Option<NodeId>> {
    if hit.node().is_some() {
        return guarded_node(tree, hit, modal).map(Some);
    }
    (modal.is_none() && tree.contains_target(hit)).then_some(None)
}

fn scoped_action(tree: &Tree, action: Option<TargetGuard>, modal: Option<NodeId>) -> Option<Option<NodeId>> {
    match action {
        Some(action) => guarded_node(tree, action, modal).map(Some),
        None => Some(None),
    }
}

fn contact_action(tree: &Tree, target: ContactTarget, button: Button, modal: Option<NodeId>) -> Option<Option<TargetGuard>> {
    let hit = scoped_hit(tree, target.hit, modal)?;
    let action = scoped_action(tree, target.action, modal)?;
    if let Some(action) = action
        && !hit.is_some_and(|hit| tree.is_logically_owned_by(hit, action))
    {
        return None;
    }
    if button == Button::Secondary {
        let receiver = hit.and_then(|node| {
            tree.logical_ancestors(node).find(|&id| {
                tree.interactive_in(id, modal)
                    && (tree.link(id).is_some()
                        || tree.handler(id, HandlerKind::SecondaryPress).is_some()
                        || tree.handler(id, HandlerKind::ContextMenu).is_some())
            })
        });
        return Some(receiver.map(|node| tree.guard(node)));
    }
    Some(target.action)
}

fn handler_intent(tree: &Tree, target: TargetGuard, kind: HandlerKind, payload: InteractionPayload) -> Option<HandlerIntent> {
    let node = intents::handler_target(tree, target, kind)?;
    let handler = tree.handler(node, kind);
    if handler.is_none() {
        let synthetic = match kind {
            HandlerKind::Press => tree.link(node).is_some(),
            HandlerKind::SecondaryPress => std::iter::successors(Some(node), |&node| tree.logical_parent(node)).any(|node| {
                [HandlerKind::Link, HandlerKind::ContextMenu, HandlerKind::SecondaryPress]
                    .into_iter()
                    .any(|kind| tree.handler(node, kind).is_some())
            }),
            _ => false,
        };
        if !synthetic {
            return None;
        }
    }
    Some(HandlerIntent { target, kind, payload, handler })
}

fn scroll_axes(tree: &Tree, node: NodeId) -> (bool, bool) {
    tree.scroll(node).map_or((false, false), |slot| (slot.policy.axes.allows_x(), slot.policy.axes.allows_y()))
}

fn scroll_target(tree: &Tree, hit: Option<NodeId>, delta: Vec2) -> Option<NodeId> {
    let hit = hit?;
    let modal = tree.front_modal();
    let nearest = |x, y| {
        tree.ancestor_matching(hit, |node| {
            let (sx, sy) = scroll_axes(tree, node);
            (sx && x || sy && y) && tree.interactive_in(node, modal)
        })
    };
    let horizontal = delta.x.abs() > delta.y.abs();
    nearest(horizontal, !horizontal).or_else(|| nearest(delta.x != 0.0, delta.y != 0.0))
}
