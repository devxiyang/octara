use super::{InteractionDecision, InteractionIntent, finite, guarded_node};
use crate::model::{
    geometry::{Point, Vec2},
    identity::TargetGuard,
    input::{InteractionEvent, PointerId},
    style::ScrollbarVisibility,
};
use crate::tree::{NodeFlags, NodeId, Tree};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollbarAxis {
    Horizontal,
    Vertical,
}

impl ScrollbarAxis {
    pub fn position(self, point: Point) -> f32 {
        match self {
            Self::Horizontal => point.x,
            Self::Vertical => point.y,
        }
    }

    pub fn offset(self, offset: Vec2) -> f32 {
        self.position(Point::new(offset.x, offset.y))
    }

    pub fn vector(self, distance: f32) -> Vec2 {
        match self {
            Self::Horizontal => Vec2::new(distance, 0.0),
            Self::Vertical => Vec2::new(0.0, distance),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollbarKey {
    pub node: NodeId,
    pub axis: ScrollbarAxis,
}

#[derive(Clone, Copy, Debug)]
pub enum ScrollbarPart {
    Thumb { travel: f32 },
    Track { page_delta: f32 },
}

#[derive(Clone, Copy, Debug)]
pub struct ScrollbarHit {
    pub key: ScrollbarKey,
    pub part: ScrollbarPart,
}

#[derive(Clone, Copy, Debug)]
pub struct ScrollbarScroll {
    pub target: TargetGuard,
    pub axis: ScrollbarAxis,
    pub phase: ScrollbarPhase,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollbarPhase {
    Start { travel: f32 },
    Move { distance: f32 },
    End,
    Cancel,
    Page { delta: f32 },
}

impl ScrollbarScroll {
    pub fn resolve(self, tree: &Tree) -> Option<NodeId> {
        guarded_node(tree, self.target, tree.front_modal()).filter(|&node| scrollbar_target(tree, node))
    }
}

pub(super) fn scrollbar_target(tree: &Tree, node: NodeId) -> bool {
    tree.is_interactive(node)
        && tree.scroll(node).is_some()
        && tree.visual(node).scrollbar != ScrollbarVisibility::Hidden
        && tree.node(node).is_some_and(|core| !core.flags.contains(NodeFlags::POINTER_EVENTS_NONE))
}

#[derive(Clone, Copy)]
pub(super) struct ScrollbarCapture {
    id: PointerId,
    pub(super) key: ScrollbarKey,
    pub(super) target: TargetGuard,
    start: f32,
    pub(super) thumb: bool,
}

impl ScrollbarCapture {
    pub(super) fn resolve(self, tree: &Tree) -> Option<NodeId> {
        guarded_node(tree, self.target, tree.front_modal()).filter(|&node| scrollbar_target(tree, node))
    }

    pub(super) fn begin(tree: &Tree, id: PointerId, pos: Point, hit: ScrollbarHit, decision: &mut InteractionDecision) -> Self {
        let target = tree.guard(hit.key.node);
        let thumb = matches!(hit.part, ScrollbarPart::Thumb { travel } if travel.is_finite() && travel > 0.0);
        let capture = Self { id, key: hit.key, target, start: hit.key.axis.position(pos), thumb };
        match hit.part {
            ScrollbarPart::Thumb { travel } if thumb => capture.emit(ScrollbarPhase::Start { travel }, decision),
            ScrollbarPart::Track { page_delta } => capture.emit(ScrollbarPhase::Page { delta: page_delta }, decision),
            _ => {}
        }
        capture
    }

    pub(super) fn handle(self, event: InteractionEvent, capture: &mut Option<Self>, decision: &mut InteractionDecision) -> bool {
        match event {
            InteractionEvent::PointerDown { .. } => {}
            InteractionEvent::PointerMove { id, pos, .. } if id == self.id => self.move_to(pos, decision),
            InteractionEvent::PointerUp { id, pos, .. } if id == self.id => {
                self.move_to(pos, decision);
                if self.thumb {
                    self.emit(ScrollbarPhase::End, decision);
                }
                *capture = None;
            }
            InteractionEvent::PointerCancel { id } if id == self.id => {
                self.cancel(decision);
                *capture = None;
            }
            _ => return false,
        }
        true
    }

    fn move_to(self, pos: Point, decision: &mut InteractionDecision) {
        if self.thumb && finite(pos) {
            self.emit(ScrollbarPhase::Move { distance: self.key.axis.position(pos) - self.start }, decision);
        }
    }

    pub(super) fn cancel(self, decision: &mut InteractionDecision) {
        if self.thumb {
            self.emit(ScrollbarPhase::Cancel, decision);
        }
    }

    fn emit(self, phase: ScrollbarPhase, decision: &mut InteractionDecision) {
        decision.intents.push(InteractionIntent::Scrollbar(ScrollbarScroll { target: self.target, axis: self.key.axis, phase }));
    }
}
