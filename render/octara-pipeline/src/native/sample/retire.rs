//! Retire visible paint from the last submitted frame on the CPU clock.

use super::FramePublication;
use super::geometry::{Geometry, Insertion, InsertionOrigin, NodeGeometry, compose, inverse, matrix, union};
use super::paint::{Leaf, PaintOp};
use octara_core::model::geometry::{Rect, Side};
use octara_core::model::identity::{EntityMap, ExitTicket};
use octara_core::model::input::HostReply;
use octara_core::model::motion::{PropClass, Track, TransitionOffset, TransitionPhase};
use octara_core::model::style::Direction;
use octara_core::tree::{NodeId, RetiredNode, Tree, TreeDelta};
use octara_render::frame::abi::{CLIP_ROOT, ClipShape, Transform2D};
use octara_render::frame::assets::ImageBindingSource;
use std::{sync::Arc, time::Duration};

#[derive(Clone)]
pub(super) struct FrozenClip {
    pub(super) transform: Transform2D,
    pub(super) shape: ClipShape,
    pub(super) flags: u32,
    pub(super) moves_with_layer: bool,
}

#[derive(Clone)]
pub(super) struct FrozenLayer {
    pub(super) node: NodeId,
    pub(super) geometry: NodeGeometry,
    pub(super) leaf: Arc<Leaf>,
    pub(super) glass: super::paint::GlassPresentation,
    pub(super) clip: Vec<FrozenClip>,
    pub(super) child_clip: Vec<FrozenClip>,
}

#[derive(Clone)]
pub(super) struct ExitPaint {
    ticket: ExitTicket,
    track: Track,
    spatial: Option<ExitTransform>,
    root_opacity: f32,
    deadline: Duration,
    pub(super) before: Option<NodeId>,
    pub(super) order: usize,
    pub(super) bounds: Rect,
    pub(super) layers: Vec<FrozenLayer>,
}

impl ExitPaint {
    pub(super) fn opacity(&self, now: Duration) -> f32 {
        (1.0 - self.track.value(now.as_secs_f64()) as f32).clamp(0.0, 1.0)
    }

    pub(super) fn transform(&self, now: Duration) -> Option<[f32; 6]> {
        let spatial = self.spatial?;
        let progress = self.track.value(now.as_secs_f64()) as f32;
        let local = Rect::new(0.0, 0.0, spatial.layout.w, spatial.layout.h);
        let pose = spatial.phase.transform(progress, spatial.layout, spatial.anchor, spatial.rtl).device_matrix(local, 1.0);
        Some(compose(compose(spatial.world, matrix(pose)?), inverse(spatial.world)?))
    }
}

#[derive(Clone, Copy)]
struct ExitTransform {
    phase: TransitionPhase,
    layout: Rect,
    world: [f32; 6],
    anchor: Option<(Rect, Side)>,
    rtl: bool,
}

#[derive(Default)]
pub(super) struct Retirement {
    active: EntityMap<ExitPaint>,
    staged: EntityMap<Option<ExitPaint>>,
    reversals: Vec<(NodeId, Insertion)>,
}

impl Retirement {
    pub(super) fn stage(
        &mut self,
        tree: &Tree,
        delta: &TreeDelta,
        submitted: Option<&FramePublication>,
        now: Duration,
        reduced_motion: bool,
    ) -> (Vec<HostReply>, Option<Duration>) {
        let mut replies = Vec::new();
        let mut deadline: Option<Duration> = None;
        for &(outgoing, incoming) in &delta.exit_reentries {
            let Some(exit) = self.staged.get(outgoing).and_then(Option::as_ref).or_else(|| self.active.get(outgoing)) else { continue };
            let Some(transition) = tree.visual(incoming).transition else { continue };
            let animation = delta.animations.get(&incoming).map_or(transition.insert.animation, |action| action.animation);
            let phase = exit.spatial.map_or(TransitionPhase::new(animation, 1.0, TransitionOffset::None), |spatial| spatial.phase);
            let animation = if reduced_motion { PropClass::Opacity.reduced(animation) } else { animation };
            let opacity = tree.visual(incoming).opacity;
            let opacity_ratio = if opacity > 0.0 { exit.root_opacity / opacity } else { 1.0 };
            let origin = exit.spatial.map(|pose| InsertionOrigin { bounds: pose.layout, anchor: pose.anchor, rtl: pose.rtl });
            self.reversals.push((incoming, Insertion::reverse(exit.track, phase, now, animation, opacity_ratio, origin)));
        }
        for &change in &delta.retired {
            match change {
                RetiredNode::Destroyed(node) => {
                    self.staged.insert(node, None);
                }
                RetiredNode::Exiting { ticket, .. } if tree.accepts_exit(ticket) => {
                    let node = ticket.node;
                    if self.active.contains_key(node) || self.staged.contains_key(node) {
                        continue;
                    }
                    let exit = submitted.and_then(|frame| freeze(tree, frame, ticket, now, reduced_motion, delta));
                    if exit.is_none() {
                        replies.push(HostReply::ExitFinished(ticket));
                    }
                    self.staged.insert(node, exit);
                }
                RetiredNode::Exiting { .. } => {}
            }
        }
        if reduced_motion {
            for (node, exit) in self.active.iter() {
                if exit.spatial.is_none() || self.staged.contains_key(node) {
                    continue;
                }
                let mut exit = exit.clone();
                exit.spatial = None;
                exit.track.retime(now.as_secs_f64(), octara_core::model::motion::Animation::fade(0.14), PropClass::Opacity);
                exit.deadline = Duration::from_secs_f64(exit.track.rest_at(now.as_secs_f64()).unwrap_or(now.as_secs_f64()));
                self.staged.insert(node, Some(exit));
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
            if exit.deadline <= now {
                replies.push(HostReply::ExitFinished(exit.ticket));
            } else {
                deadline = Some(deadline.map_or(exit.deadline, |current| current.min(exit.deadline)));
            }
        }
        (replies, deadline)
    }

    pub(super) fn commit(&mut self, motion: &mut super::geometry::Motion) {
        for (node, exit) in self.staged.iter_mut() {
            if let Some(exit) = exit.take() {
                self.active.insert(node, exit);
            } else {
                self.active.remove(node);
            }
        }
        self.staged.clear();
        for (node, insertion) in self.reversals.drain(..) {
            motion.reverse_exit(node, insertion);
        }
    }

    pub(super) fn rollback(&mut self) {
        self.staged.clear();
        self.reversals.clear();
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

fn freeze(
    tree: &Tree,
    frame: &FramePublication,
    ticket: ExitTicket,
    now: Duration,
    reduced_motion: bool,
    delta: &TreeDelta,
) -> Option<ExitPaint> {
    let world = &frame.native_hits.geometry;
    let root = ticket.node;
    let start = world.order.iter().position(|&(node, leaving)| node == root && !leaving)?;
    let relative_end = world.order[start..].iter().position(|&(node, leaving)| node == root && leaving)?;
    let end = start + relative_end;
    let before = world.order[end + 1..].iter().find_map(|&(node, leaving)| (!leaving && tree.is_live(node)).then_some(node));
    let phase = tree.visual(root).transition?.remove;
    let geometry = world.nodes.get(root)?;
    let spatial = (!reduced_motion).then(|| ExitTransform {
        phase,
        layout: Rect::new(geometry.base.x, geometry.base.y, geometry.local.w, geometry.local.h),
        world: geometry.transform.m,
        anchor: geometry.transition_anchor,
        rtl: tree.text_style(root).direction == Direction::Rtl,
    });
    let action = delta.animations.get(&root);
    let authored = action.map_or(phase.animation, |change| change.animation);
    let curve = if reduced_motion { PropClass::Opacity.reduced(authored) } else { authored };
    let mut track = Track::new(0.0);
    let velocity = spatial
        .zip(action.and_then(|change| change.velocity))
        .and_then(|(spatial, velocity)| spatial.phase.progress_velocity(spatial.layout, spatial.anchor, spatial.rtl, velocity));
    if let Some(velocity) = velocity {
        track.retarget_with_velocity(1.0, velocity, now.as_secs_f64(), curve, PropClass::Opacity);
    } else {
        track.retarget(1.0, now.as_secs_f64(), curve, PropClass::Opacity);
    }
    let deadline = Duration::try_from_secs_f64(track.rest_at(now.as_secs_f64())?).ok()?;
    let mut layers = Vec::new();
    let mut bounds = Rect::default();
    let mut independent = None;
    let subtree: rustc_hash::FxHashSet<_> =
        world.order[start..end].iter().filter_map(|&(node, leaving)| (!leaving).then_some(node)).collect();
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
            glass: frame.retained_glass.get(node).copied().unwrap_or_default(),
            clip: freeze_clip(world, geometry.clip, &subtree),
            child_clip: freeze_clip(world, geometry.child_clip, &subtree),
        });
    }
    (!layers.is_empty()).then_some(ExitPaint {
        ticket,
        track,
        spatial,
        root_opacity: geometry.opacity,
        deadline,
        before,
        order: start,
        bounds,
        layers,
    })
}

fn freeze_clip(world: &Geometry, mut clip: u32, subtree: &rustc_hash::FxHashSet<NodeId>) -> Vec<FrozenClip> {
    let mut chain = Vec::new();
    while clip != CLIP_ROOT {
        let shape = world.clips[clip as usize];
        chain.push(FrozenClip {
            transform: world.nodes[shape.transform].transform,
            shape: shape.shape(),
            flags: shape.flags(),
            moves_with_layer: subtree.contains(&shape.transform),
        });
        clip = shape.parent;
    }
    chain.reverse();
    chain
}
