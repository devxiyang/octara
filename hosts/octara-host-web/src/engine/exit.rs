//! Keep the retired DOM in its paint slot while the browser fades it out.

mod pose;

use super::DomEngine;
use js_sys::Float64Array;
use octara::runtime::engine::ProjectFeedback;
use octara::tree::{ExitTicket, NodeId, RetiredNode, Tree, TreeDelta};
use octara_core::model::geometry::{Rect, Side};
use octara_core::model::input::HostReply;
use octara_core::model::motion::TransitionPhase;
use octara_core::model::motion::{Animation, PropClass, Track, affine};
use octara_core::model::overlay::AnchorTarget;
use octara_core::model::style::{Direction, Mat4};
use pose::Pose;
use rustc_hash::FxHashMap;
use std::time::Duration;
use wasm_bindgen::prelude::*;
use web_sys::HtmlElement;

#[wasm_bindgen(module = "/src/exit.js")]
extern "C" {
    fn octara_exit_style(element: &HtmlElement, visible_only: bool) -> Option<String>;
    fn octara_exit_opacity(element: &HtmlElement) -> f64;
    fn octara_exit_pose(element: &HtmlElement) -> Float64Array;
    pub(super) fn octara_record_exit_velocity(element: &HtmlElement, velocity: &[f64]);
    #[wasm_bindgen(catch)]
    fn octara_exit_start(element: &HtmlElement, opacity: &[f64], poses: &[f32], duration_ms: f64) -> Result<JsValue, JsValue>;
    fn octara_exit_remaining(animation: &JsValue, element: &HtmlElement) -> f64;
    fn octara_exit_cancel(animation: &JsValue);
}

pub(super) struct ExitPlan {
    ticket: ExitTicket,
    style: String,
    opacity: Vec<f64>,
    poses: Vec<f32>,
    reduced: bool,
    duration_ms: f64,
    ends: Duration,
}

impl ExitPlan {
    fn capture(
        element: &HtmlElement,
        pose: TransitionPose,
        ticket: ExitTicket,
        visible_only: bool,
        now: f64,
        opacity: f64,
        transaction: Option<octara_core::model::motion::AnimationTransaction>,
    ) -> Option<Self> {
        let curve = transaction.map_or(pose.phase.animation, |change| change.animation);
        let curve = if pose.reduced { PropClass::Opacity.reduced(curve) } else { curve };
        if curve == Animation::None || opacity <= 0.0 {
            return None;
        }
        let mut track = Track::new(0.0);
        let velocity = transaction
            .and_then(|change| change.velocity)
            .and_then(|velocity| pose.phase.progress_velocity(pose.bounds, pose.anchor, pose.rtl, velocity));
        track.retarget_with_velocity(1.0, velocity.unwrap_or(0.0), 0.0, curve, PropClass::Opacity);
        let duration = track.rest_at(0.0)?;
        let ends = Duration::try_from_secs_f64(now + duration).ok()?;
        let style = octara_exit_style(element, visible_only)?;
        let steps = (duration * 240.0).ceil().clamp(2.0, 1024.0) as u32;
        let base = Pose::read(octara_exit_pose(element));
        let inherited = opacity / base.alpha.max(f64::EPSILON);
        let mut poses = Vec::new();
        let opacity_values = (0..=steps)
            .map(|step| {
                let elapsed = duration * f64::from(step) / f64::from(steps);
                let progress = track.value(elapsed);
                if let Some(matrix) = pose.matrix(progress) {
                    poses.extend(pose::compose(matrix, base.drift(elapsed)).into_iter().flatten());
                }
                let drift = elapsed * (1.0 - elapsed / 0.14).max(0.0).powi(2) * base.alpha_velocity * inherited;
                ((opacity + drift) * (1.0 - progress)).clamp(0.0, 1.0)
            })
            .collect();
        Some(Self { ticket, style, opacity: opacity_values, poses, duration_ms: duration * 1000.0, ends, reduced: pose.reduced })
    }
}

pub(super) struct ExitAnimation {
    ticket: ExitTicket,
    element: HtmlElement,
    animation: JsValue,
    reduced: bool,
    ends: Duration,
}

impl Drop for ExitAnimation {
    fn drop(&mut self) {
        octara_exit_cancel(&self.animation);
    }
}

impl DomEngine {
    pub(super) fn capture_exits(&self, tree: &Tree, delta: &TreeDelta, now: f64) -> FxHashMap<NodeId, ExitPlan> {
        delta
            .retired
            .iter()
            .filter_map(|retired| {
                let RetiredNode::Exiting { ticket, visible } = *retired else { return None };
                if !tree.accepts_exit(ticket) {
                    return None;
                }
                let element = self.projected_element(ticket.node)?;
                let inherited: f64 = std::iter::successors(tree.physical_parent(ticket.node), |&parent| tree.physical_parent(parent))
                    .take_while(|&parent| !tree.is_live(parent))
                    .filter_map(|parent| self.projected_element(parent))
                    .map(|element| octara_exit_opacity(&element))
                    .product();
                let phase = tree.visual(ticket.node).transition?.remove;
                let pose = self.transition_pose(tree, ticket.node, &element, phase);
                let opacity = octara_exit_opacity(&element) * inherited;
                Some((
                    ticket.node,
                    ExitPlan::capture(&element, pose, ticket, visible, now, opacity, delta.animations.get(&ticket.node).copied())?,
                ))
            })
            .collect()
    }

    pub(super) fn stage_exit(&mut self, node: NodeId, element: &HtmlElement, plan: Option<ExitPlan>) -> Result<(), JsValue> {
        let undo = &mut self.pending().undo;
        undo.attr(element, "inert", Some(""))?;
        undo.attr(element, "aria-hidden", Some("true"))?;
        let style = plan.as_ref().map_or("display:none", |plan| plan.style.as_str());
        undo.attr(element, "style", Some(style))?;
        if let Some(plan) = plan {
            self.pending().exits.insert(node, plan);
        }
        Ok(())
    }

    pub(super) fn publish_exits(&mut self, exits: FxHashMap<NodeId, ExitPlan>) {
        for (node, plan) in exits {
            if let Some(element) = self.dom.element(node) {
                octara_record_exit_velocity(&element, &[]);
                let animation = octara_exit_start(&element, &plan.opacity, &plan.poses, plan.duration_ms).unwrap_or(JsValue::NULL);
                self.exits.insert(node, ExitAnimation { ticket: plan.ticket, element, animation, ends: plan.ends, reduced: plan.reduced });
            }
        }
    }

    pub(super) fn capture_reentries(&mut self, delta: &TreeDelta) {
        for &(outgoing, incoming) in &delta.exit_reentries {
            if let Some(exit) = self.exits.get(&outgoing) {
                let pose = Pose::read(octara_exit_pose(&exit.element));
                self.pending().reentries.insert(incoming, pose);
            }
        }
    }

    pub(super) fn reduce_active_exits(&mut self, now: Duration) {
        for exit in self.exits.values_mut().filter(|exit| !exit.reduced) {
            if octara_exit_remaining(&exit.animation, &exit.element) > 0.0 {
                let mut fade = Track::new(octara_exit_opacity(&exit.element));
                fade.retarget(0.0, 0.0, Animation::fade(0.14), PropClass::Opacity);
                let opacity: [f64; 35] = std::array::from_fn(|frame| fade.value(frame as f64 * 0.14 / 34.0));
                octara_exit_cancel(&exit.animation);
                exit.animation = octara_exit_start(&exit.element, &opacity, &[], 140.0).unwrap_or(JsValue::NULL);
                exit.ends = now + Duration::from_millis(140);
                exit.reduced = true;
            }
        }
    }

    fn transition_pose(&self, tree: &Tree, node: NodeId, element: &HtmlElement, phase: TransitionPhase) -> TransitionPose {
        let bounds = super::flip::bounds(element);
        let anchor = tree.overlay(node).and_then(|overlay| overlay.target).and_then(|(target, placement)| {
            let target = match target {
                AnchorTarget::Node(node) => super::flip::bounds(&self.projected_element(node)?),
                _ => return None,
            };
            let side = match placement.side {
                Side::Top | Side::Bottom if bounds.y >= target.bottom() => Side::Bottom,
                Side::Top | Side::Bottom if bounds.bottom() <= target.y => Side::Top,
                Side::Left | Side::Right if bounds.x >= target.right() => Side::Right,
                Side::Left | Side::Right if bounds.right() <= target.x => Side::Left,
                side => side,
            };
            Some((target, side))
        });
        TransitionPose { bounds, phase, anchor, rtl: tree.text_style(node).direction == Direction::Rtl, reduced: self.reduced_motion }
    }

    pub(super) fn entry_transition(
        &self,
        tree: &Tree,
        delta: &TreeDelta,
        node: NodeId,
        element: &HtmlElement,
        now: f64,
    ) -> Option<EntryTransition> {
        let phase = tree.visual(node).transition?.insert;
        let curve = delta.animations.get(&node).map_or(phase.animation, |transaction| transaction.animation);
        let curve = if self.reduced_motion { PropClass::Opacity.reduced(curve) } else { curve };
        if curve == Animation::None {
            return None;
        }
        let pose = self.transition_pose(tree, node, element, phase);
        let mut track = Track::new(1.0);
        let mut alpha = Track::new(0.0);
        let mut reentry = None;
        if let Some(source) = self.pending.as_ref().and_then(|pending| pending.reentries.get(&node)).copied() {
            let target = Pose::read(octara_exit_pose(element));
            let opacity = f64::from(tree.visual(node).opacity).max(f64::EPSILON);
            alpha = Track::new(source.alpha / opacity);
            alpha.retarget_with_velocity(1.0, source.alpha_velocity / opacity, now, curve, PropClass::Opacity);
            if !self.reduced_motion {
                reentry = source.movement(target, now, curve).map(std::sync::Arc::new);
            }
        } else {
            track.retarget(0.0, now, curve, PropClass::Opacity);
            alpha.retarget(1.0, now, curve, PropClass::Opacity);
        }
        Some(EntryTransition { pose, track, alpha, reentry })
    }

    pub(super) fn report_exits(&self, tree: &Tree, now: f64, feedback: &mut ProjectFeedback) {
        let pending = self.pending.as_ref().expect("an open DOM projection");
        let now = Duration::try_from_secs_f64(now).unwrap_or_default();
        let mut finished = Vec::new();
        for (&node, exit) in &self.exits {
            if !tree.accepts_exit(exit.ticket) || pending.retired.contains(&node) {
                continue;
            }
            let remaining = octara_exit_remaining(&exit.animation, &exit.element);
            if remaining <= 0.0 {
                finished.push(exit.ticket);
                continue;
            }
            // The predicted deadline wakes the host. WAAPI may start on a later frame.
            let deadline = if self.reduced_motion && !exit.reduced {
                now + Duration::from_millis(140)
            } else if exit.ends > now {
                exit.ends
            } else {
                let remaining = Duration::try_from_secs_f64(remaining / 1000.0).unwrap_or(Duration::MAX);
                now.saturating_add(remaining.max(self.frame_interval))
            };
            feedback.next_deadline = Some(feedback.next_deadline.map_or(deadline, |previous| previous.min(deadline)));
        }
        finished.sort_unstable_by_key(|ticket| ticket.node);
        feedback.replies.extend(finished.into_iter().map(HostReply::ExitFinished));
        for exit in pending.exits.values().filter(|exit| tree.accepts_exit(exit.ticket)) {
            feedback.next_deadline = Some(feedback.next_deadline.map_or(exit.ends, |deadline| deadline.min(exit.ends)));
        }
    }
}

#[derive(Clone, Copy)]
struct TransitionPose {
    phase: TransitionPhase,
    bounds: Rect,
    anchor: Option<(Rect, Side)>,
    rtl: bool,
    reduced: bool,
}

impl TransitionPose {
    fn matrix(self, progress: f64) -> Option<Mat4> {
        (!self.reduced).then(|| {
            let bounds = self.bounds;
            let local = Rect::new(0.0, 0.0, bounds.w, bounds.h);
            self.phase.transform(progress as f32, bounds, self.anchor, self.rtl).device_matrix(local, 1.0)
        })
    }
}

pub(super) use pose::Pose as ReentryPose;

#[derive(Clone)]
pub(super) struct EntryTransition {
    pose: TransitionPose,
    track: Track,
    alpha: Track,
    reentry: Option<std::sync::Arc<[Track; 6]>>,
}

impl EntryTransition {
    pub(super) fn rest_at(&self, now: f64) -> Option<f64> {
        self.track
            .rest_at(now)
            .into_iter()
            .chain(self.alpha.rest_at(now))
            .chain(self.reentry.iter().flat_map(|tracks| tracks.iter().filter_map(|track| track.rest_at(now))))
            .reduce(f64::max)
    }

    pub(super) fn sample(&self, now: f64) -> Option<(Option<Mat4>, f32, bool)> {
        self.rest_at(now)?;
        let matrix = if let Some(tracks) = &self.reentry {
            Some(pose::lift(affine::compose(tracks.each_ref().map(|track| track.value(now)))))
        } else if self.track.moving(now) {
            self.pose.matrix(self.track.value(now))
        } else {
            None
        };
        Some((matrix, self.alpha.value(now).max(0.0) as f32, self.reentry.is_some()))
    }

    pub(super) fn record_velocity(&self, element: &HtmlElement, now: f64, opacity: f32) {
        let Some(tracks) = self.reentry.as_ref().filter(|_| self.rest_at(now).is_some()) else {
            octara_record_exit_velocity(element, &[]);
            return;
        };
        let parts = tracks.each_ref().map(|track| track.sample(now));
        let [a, b, c, d, x, y] = affine::matrix_velocity(parts.map(|(value, _)| value), parts.map(|(_, speed)| speed));
        let alpha = self.alpha.sample(now).1 * f64::from(opacity);
        octara_record_exit_velocity(element, &[a, b, 0.0, 0.0, c, d, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, x, y, 0.0, 0.0, alpha]);
    }

    pub(super) fn reduce(mut self, now: f64) -> Self {
        self.pose.reduced = true;
        self.track.set(0.0);
        self.reentry = None;
        self.alpha.retime(now, Animation::fade(0.14), PropClass::Opacity);
        self
    }
}
