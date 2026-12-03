//! Retire visible paint from the last submitted frame on the CPU clock.

use super::FramePublication;
use super::geometry::{Geometry, NodeGeometry, union};
use super::paint::{Leaf, PaintOp};
use octara_core::model::geometry::Rect;
use octara_core::model::identity::{EntityMap, ExitTicket};
use octara_core::model::input::HostReply;
use octara_core::model::motion::{PropClass, Track};
use octara_core::tree::{NodeId, RetiredNode, Tree};
use octara_render::frame::abi::{CLIP_ROOT, ClipShape, Transform2D};
use octara_render::frame::assets::ImageBindingSource;
use std::{sync::Arc, time::Duration};

pub(super) struct FrozenClip {
    pub(super) transform: Transform2D,
    pub(super) shape: ClipShape,
    pub(super) flags: u32,
}

pub(super) struct FrozenLayer {
    pub(super) node: NodeId,
    pub(super) geometry: NodeGeometry,
    pub(super) leaf: Arc<Leaf>,
    pub(super) clip: Vec<FrozenClip>,
    pub(super) child_clip: Vec<FrozenClip>,
}

pub(super) struct ExitPaint {
    ticket: ExitTicket,
    track: Track,
    deadline: Duration,
    pub(super) before: Option<NodeId>,
    pub(super) order: usize,
    pub(super) bounds: Rect,
    pub(super) layers: Vec<FrozenLayer>,
}

impl ExitPaint {
    pub(super) fn opacity(&self, now: Duration) -> f32 {
        (self.track.value(now.as_secs_f64()) as f32).clamp(0.0, 1.0)
    }
}

#[derive(Default)]
pub(super) struct Retirement {
    active: EntityMap<ExitPaint>,
    staged: EntityMap<Option<ExitPaint>>,
}

impl Retirement {
    pub(super) fn stage(
        &mut self,
        tree: &Tree,
        changes: &[RetiredNode],
        submitted: Option<&FramePublication>,
        now: Duration,
        reduced_motion: bool,
    ) -> crate::gpu_emit::EmitFeedback {
        let mut feedback = crate::gpu_emit::EmitFeedback::default();
        for &change in changes {
            match change {
                RetiredNode::Destroyed(node) => {
                    self.staged.insert(node, None);
                }
                RetiredNode::Exiting { ticket, .. } if tree.accepts_exit(ticket) => {
                    let node = ticket.node;
                    if self.active.contains_key(node) || self.staged.contains_key(node) {
                        continue;
                    }
                    let exit = submitted.filter(|_| !reduced_motion).and_then(|frame| freeze(tree, frame, ticket, now));
                    if exit.is_none() {
                        feedback.replies.push(HostReply::ExitFinished(ticket));
                    }
                    self.staged.insert(node, exit);
                }
                RetiredNode::Exiting { .. } => {}
            }
        }
        for exit in self
            .active
            .iter()
            .filter(|(node, _)| !self.staged.contains_key(*node))
            .map(|(_, exit)| exit)
            .chain(self.staged.iter().filter_map(|(_, exit)| exit.as_ref()))
        {
            if !tree.accepts_exit(exit.ticket) {
                continue;
            }
            if reduced_motion || exit.deadline <= now {
                feedback.replies.push(HostReply::ExitFinished(exit.ticket));
            } else {
                feedback.deadline = Some(feedback.deadline.map_or(exit.deadline, |current| current.min(exit.deadline)));
            }
        }
        feedback
    }

    pub(super) fn commit(&mut self) {
        for (node, exit) in self.staged.iter_mut() {
            if let Some(exit) = exit.take() {
                self.active.insert(node, exit);
            } else {
                self.active.remove(node);
            }
        }
        self.staged.clear();
    }

    pub(super) fn rollback(&mut self) {
        self.staged.clear();
    }

    pub(super) fn active(&self) -> impl Iterator<Item = &ExitPaint> {
        self.active.iter().map(|(_, exit)| exit)
    }

    pub(super) fn schedule(&self, geometry: &mut Geometry, now: Duration, interval: Duration) {
        for exit in self.active().filter(|exit| exit.deadline > now) {
            geometry.schedule(now.saturating_add(interval).min(exit.deadline));
        }
    }
}

fn freeze(tree: &Tree, frame: &FramePublication, ticket: ExitTicket, now: Duration) -> Option<ExitPaint> {
    let world = &frame.native_hits.geometry;
    let root = ticket.node;
    let start = world.order.iter().position(|&(node, leaving)| node == root && !leaving)?;
    let relative_end = world.order[start..].iter().position(|&(node, leaving)| node == root && leaving)?;
    let end = start + relative_end;
    let before = world.order[end + 1..].iter().find_map(|&(node, leaving)| (!leaving && tree.is_live(node)).then_some(node));
    let curve = tree.visual(root).motion.opacity;
    let mut track = Track::new(1.0);
    track.retarget(0.0, now.as_secs_f64(), curve, PropClass::Opacity);
    let deadline = Duration::try_from_secs_f64(track.rest_at(now.as_secs_f64())?).ok()?;
    let mut layers = Vec::new();
    let mut bounds = Rect::default();
    let mut independent = None;
    for &(node, leaving) in &world.order[start..end] {
        if let Some(skip) = independent {
            if leaving && node == skip {
                independent = None;
            }
            continue;
        }
        if leaving {
            continue;
        }
        if node != root && tree.pending_exit(node).is_some() {
            independent = Some(node);
            continue;
        }
        let Some(leaf) = frame.retained_leaves.get(node) else { continue };
        let geometry = &world.nodes[node];
        if geometry.total_opacity <= 0.0
            || leaf
                .ops
                .iter()
                .any(|op| matches!(op, PaintOp::Cutout { .. } | PaintOp::Image { asset: ImageBindingSource::External(_), .. }))
        {
            continue;
        }
        let extent = super::geometry::rect_bounds(geometry.transform.m, leaf.bounds).intersect(&geometry.clip_bounds);
        if extent.is_empty() {
            continue;
        }
        bounds = union(bounds, extent);
        layers.push(FrozenLayer {
            node,
            geometry: geometry.frozen(),
            leaf: Arc::clone(leaf),
            clip: freeze_clip(world, geometry.clip),
            child_clip: freeze_clip(world, geometry.child_clip),
        });
    }
    (!layers.is_empty()).then_some(ExitPaint { ticket, track, deadline, before, order: start, bounds, layers })
}

fn freeze_clip(world: &Geometry, mut clip: u32) -> Vec<FrozenClip> {
    let mut chain = Vec::new();
    while clip != CLIP_ROOT {
        let shape = world.clips[clip as usize];
        chain.push(FrozenClip { transform: world.nodes[shape.transform].transform, shape: shape.shape(), flags: shape.flags() });
        clip = shape.parent;
    }
    chain.reverse();
    chain
}
