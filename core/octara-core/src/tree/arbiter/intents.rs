//! Guarded decisions and interaction payloads shared by hosts.

use super::*;

#[derive(Clone, Copy, Debug)]
pub struct Tuning {
    pub drag_threshold: f32,
    pub touch_drag_threshold: f32,
    pub double_click: Duration,
    pub double_tap: Duration,
    pub double_tap_slop: f32,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            drag_threshold: 4.0,
            touch_drag_threshold: 8.0,
            double_click: Duration::from_millis(500),
            double_tap: Duration::from_millis(400),
            double_tap_slop: 16.0,
        }
    }
}

impl Tuning {
    pub(super) fn record_press(
        self,
        previous: &mut Option<LastPress>,
        target: TargetGuard,
        kind: PointerKind,
        pos: Point,
        now: Duration,
    ) -> u32 {
        let (gap, slop) =
            if kind == PointerKind::Touch { (self.double_tap, self.double_tap_slop) } else { (self.double_click, self.drag_threshold) };
        let count = previous
            .filter(|last| {
                last.target == target
                    && last.kind == kind
                    && now.checked_sub(last.now).is_some_and(|elapsed| elapsed <= gap)
                    && distance(last.pos, pos) <= slop
            })
            .map_or(1, |last| last.count.saturating_add(1));
        *previous = Some(LastPress { target, kind, pos, now, count });
        count
    }
}

#[derive(Clone, Copy, Default)]
pub struct InteractionContext<'a> {
    /// The cycle's virtual monotonic time.
    pub now: Duration,
    pub keyboard_open: bool,
    pub pointer: Option<PointerGeometry<'a>>,
    pub text_selection: bool,
    pub platform_drag_out: bool,
    pub scrollbar: Option<ScrollbarHit>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragPhase {
    Start,
    Move,
    End,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drag {
    pub phase: DragPhase,
    /// Window-space pointer position.
    pub pos: Point,
    pub displacement: Vec2,
    /// Recent window-space velocity in logical pixels per second.
    pub velocity: Vec2,
}

#[derive(Clone, Debug, PartialEq)]
pub enum InteractionPayload {
    None,
    Press { pos: Point, modifiers: Modifiers },
    Drag(Drag),
    DragOut { contact: Option<PointerId> },
    Drop { event: DropEvent, keyboard: bool },
    DropHover { event: DropHover, keyboard: bool },
    TouchScroll { available: Vec2 },
    Overscroll(crate::model::input::OverscrollEvent),
}

#[derive(Clone, Debug, PartialEq)]
pub struct HandlerIntent {
    pub target: TargetGuard,
    pub kind: HandlerKind,
    pub payload: InteractionPayload,
    pub(super) handler: Option<HandlerId>,
}

impl HandlerIntent {
    /// Check the allocation, modal barrier, and handler registration at delivery time.
    pub fn resolve(&self, tree: &Tree) -> Option<HandlerId> {
        let node = handler_target(tree, self.target, self.kind)?;
        let current = match &self.payload {
            InteractionPayload::Drop { event, keyboard } => {
                transfer::transfer_is_current(tree, node, event.source, &event.kind, &event.data)
                    && (!keyboard || transfer::keyboard_position(tree, event.source, node) == Some(event.position))
            }
            InteractionPayload::DropHover { event, keyboard } if event.position.is_some() => {
                transfer::transfer_is_current(tree, node, event.source, &event.payload.kind, &event.payload.data)
                    && (!keyboard || transfer::keyboard_position(tree, event.source, node) == event.position)
            }
            _ => true,
        };
        if !current {
            return None;
        }
        self.handler.filter(|&handler| tree.handler(node, self.kind) == Some(handler))
    }

    /// A synthetic inline link targeted by a default press.
    pub fn resolve_link(&self, tree: &Tree) -> Option<NodeId> {
        if self.handler.is_some() || !matches!(self.kind, HandlerKind::Press | HandlerKind::SecondaryPress) {
            return None;
        }
        let link = handler_target(tree, self.target, self.kind)?;
        tree.link(link).map(|_| link)
    }
}

pub(super) fn handler_target(tree: &Tree, target: TargetGuard, kind: HandlerKind) -> Option<NodeId> {
    let node = guarded_node(tree, target, tree.front_modal())?;
    let activation = matches!(kind, HandlerKind::Press | HandlerKind::Toggle | HandlerKind::DoublePress | HandlerKind::SecondaryPress);
    (!activation || !tree.is_busy(node)).then_some(node)
}

#[derive(Clone, Copy, Debug)]
pub struct FocusHandoff {
    pub(super) hit: TargetGuard,
    pub(super) action: Option<TargetGuard>,
    pub(super) outside_dismissal: bool,
}

impl FocusHandoff {
    /// Resolve a guarded pointer focus request against the current scopes.
    pub fn resolve(self, tree: &Tree) -> Option<RuntimeOp> {
        let modal = tree.front_modal();
        let hit = scoped_hit(tree, self.hit, modal)?;
        let action = scoped_action(tree, self.action, modal)?;
        let preserve = hit.is_some_and(|id| {
            tree.logical_ancestors(id).any(|id| tree.node(id).is_some_and(|core| core.flags.contains(NodeFlags::PRESERVE_FOCUS)))
        });
        let node = action.filter(|&node| tree.focusable_in(node, modal));
        (!preserve && (!self.outside_dismissal || node.is_some())).then_some(RuntimeOp::SetFocus { node, visible: false })
    }

    pub fn focus_leave(self, tree: &Tree, previous: NodeId) -> Option<HandlerIntent> {
        if self.outside_dismissal {
            return None;
        }
        focus_leave(tree, previous, tree.focus().or_else(|| self.hit.node()))
    }
}

/// The active eligible layer whose logical scope a focus move has left.
pub fn focus_leave(tree: &Tree, previous: NodeId, next: Option<NodeId>) -> Option<HandlerIntent> {
    let layer = tree.front_layer(tree.front_modal(), |node, policy| {
        policy.dismiss_on_focus_leave && tree.handler(node, HandlerKind::Dismiss).is_some()
    })?;
    if !tree.is_in_interaction_scope(previous, layer) || next.is_some_and(|node| tree.is_in_interaction_scope(node, layer)) {
        return None;
    }
    handler_intent(tree, tree.guard(layer), HandlerKind::Dismiss, InteractionPayload::None)
}

/// A guarded activation that follows dismissal and focus handoff.
#[derive(Debug)]
pub struct ActivationIntent {
    pub(super) hit: TargetGuard,
    pub(super) action: TargetGuard,
    pub(super) kind: ActivationKind,
    pub(super) extends_link_selection: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum ActivationKind {
    Pointer { button: Button, kind: PointerKind, pos: Point, modifiers: Modifiers, now: Duration },
    FocusGroup { group: TargetGuard },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchScrollPhase {
    Start,
    Move,
    End,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchScrollStage {
    Pre,
    Post,
}

/// A captured touch delta. The cycle offers it to Pre, the viewport, and Post in order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TouchScrollIntent {
    pub target: TargetGuard,
    pub contact: PointerId,
    pub phase: TouchScrollPhase,
    pub delta: Vec2,
    pub at: Duration,
}

impl TouchScrollIntent {
    pub fn handler(self, tree: &Tree, stage: TouchScrollStage, available: Vec2) -> Option<HandlerIntent> {
        if !self.moves() || available == Vec2::default() {
            return None;
        }
        let kind = match stage {
            TouchScrollStage::Pre => HandlerKind::TouchScrollPre,
            TouchScrollStage::Post => HandlerKind::TouchScrollPost,
        };
        handler_intent(tree, self.target, kind, InteractionPayload::TouchScroll { available })
    }

    /// Filter the requested viewport motion to the captured container's scroll axes.
    /// The cycle supplies the amount actually consumed using its current scroll bounds.
    pub fn viewport_delta(self, tree: &Tree, available: Vec2) -> Option<Vec2> {
        if !self.moves() {
            return None;
        }
        let node = guarded_node(tree, self.target, tree.front_modal())?;
        let (x, y) = scroll_axes(tree, node);
        Some(Vec2::new(if x { available.x } else { 0.0 }, if y { available.y } else { 0.0 }))
    }

    /// Offers the exact signed remainder to the next stage, bounding invalid consumption.
    pub fn remaining(available: Vec2, used: Vec2) -> Vec2 {
        fn axis(available: f32, used: f32) -> f32 {
            if available.is_finite() && used.is_finite() {
                available - used.clamp(available.min(0.0), available.max(0.0))
            } else {
                available
            }
        }
        Vec2::new(axis(available.x, used.x), axis(available.y, used.y))
    }

    fn moves(self) -> bool {
        matches!(self.phase, TouchScrollPhase::Start | TouchScrollPhase::Move)
    }
}

#[derive(Debug)]
pub enum InteractionIntent {
    Invoke(HandlerIntent),
    Gesture(GestureIntent),
    Focus(FocusHandoff),
    Activate(ActivationIntent),
    TextPointer(TextPointerIntent),
    TouchScroll(TouchScrollIntent),
    Scrollbar(ScrollbarScroll),
    WindowDrag { target: TargetGuard, maximize: bool },
}

/// Apply tree operations first, then settle each intent in order before resolving the next.
#[derive(Default)]
pub struct InteractionDecision {
    pub operations: Vec<RuntimeOp>,
    pub intents: Vec<InteractionIntent>,
}

impl InteractionDecision {
    pub(super) fn invoke(&mut self, tree: &Tree, target: TargetGuard, kind: HandlerKind, payload: InteractionPayload) {
        if let Some(intent) = handler_intent(tree, target, kind, payload) {
            self.intents.push(InteractionIntent::Invoke(intent));
        }
    }

    pub(super) fn dismiss(&mut self, tree: &Tree, layer: NodeId) {
        self.invoke(tree, tree.guard(layer), HandlerKind::Dismiss, InteractionPayload::None);
    }

    pub(super) fn pointer_focus(&mut self, tree: &Tree, focus: Option<FocusHandoff>, dismissal: Option<NodeId>) {
        let locked = dismissal.is_some()
            && focus.and_then(|focus| focus.action).and_then(TargetGuard::node).is_some_and(|node| !tree.is_focusable(node));
        if let Some(layer) = dismissal.filter(|_| locked) {
            self.dismiss(tree, layer);
        }
        self.intents.extend(focus.map(InteractionIntent::Focus));
        if let Some(layer) = dismissal.filter(|_| !locked) {
            self.dismiss(tree, layer);
        }
    }

    pub(super) fn state(&mut self, node: NodeId, state: State, on: bool) {
        self.operations.push(RuntimeOp::SetState { node, state, on });
    }
}
