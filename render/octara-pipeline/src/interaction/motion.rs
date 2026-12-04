//! Logical layout motion shared by paint and input sampling.

use crate::projected::DenseProjected;
use octara_core::model::geometry::{Rect, Size, Vec2};
use octara_core::model::motion::{Animation, FlipSample, FlipTrack, PropClass, Track};
use octara_core::runtime::layout::LayoutKernel;
use octara_core::tree::{NodeId, Tree, TreeDelta};
use rustc_hash::FxHashMap;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct LayoutFlip {
    track: FlipTrack,
    target: Rect,
    scale_content: bool,
    presented: Option<PresentedMotion>,
}

impl LayoutFlip {
    fn rest_at(self, now: f64) -> Option<f64> {
        self.presented.map_or_else(|| self.track.rest_at(now), |motion| motion.rest_at(now))
    }

    pub(super) fn sample_match(self, now: f64) -> Option<MatchSample> {
        let motion = self.presented?;
        motion.rest_at(now)?;
        Some(MatchSample { origin: motion.origin, progress: motion.progress.sample(now), momentum: motion.momentum.sample(now) })
    }

    pub(super) fn sample(self, bounds: Rect, now: f64) -> Option<FlipSample> {
        if self.presented.is_some() {
            return None;
        }
        let mut sample = self.track.sample(self.scale_content, self.target, now)?;
        sample.clip = sample.clip.map(|clip| Rect::new(bounds.x, bounds.y, clip.w, clip.h));
        Some(sample)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct PresentedGeometry {
    pub(crate) transform: [f32; 6],
    pub(crate) size: Size,
    pub(crate) velocity: Option<[f64; 6]>,
}

#[derive(Clone, Copy, PartialEq)]
struct PresentedMotion {
    origin: PresentedGeometry,
    progress: Track,
    momentum: Track,
}

impl PresentedMotion {
    fn new(origin: PresentedGeometry, now: f64, animation: Animation) -> Self {
        // The two linear spring responses are combined in paint space once the
        // actual settled affine (including authored transforms) is available.
        let mut progress = Track::new(MOTION_UNIT);
        progress.retarget(0.0, now, animation, PropClass::Factor);
        let mut momentum = Track::new(0.0);
        if origin.velocity.is_some() && matches!(animation, Animation::Spring(_)) {
            momentum.retarget_with_velocity(0.0, MOTION_UNIT, now, animation, PropClass::Factor);
        }
        Self { origin, progress, momentum }
    }

    fn rest_at(self, now: f64) -> Option<f64> {
        self.progress.rest_at(now).into_iter().chain(self.momentum.rest_at(now)).reduce(f64::max)
    }
}

const MOTION_UNIT: f64 = 4096.0;

pub(crate) struct MatchSample {
    origin: PresentedGeometry,
    progress: (f64, f64),
    momentum: (f64, f64),
}

impl MatchSample {
    pub(crate) fn apply(self, rect: Rect, settled: [f32; 6]) -> Option<([f32; 6], [f64; 6])> {
        use octara_core::model::motion::affine;
        let mut origin = self.origin.transform.map(f64::from);
        let sx = f64::from(self.origin.size.width / rect.w.max(f32::EPSILON));
        let sy = f64::from(self.origin.size.height / rect.h.max(f32::EPSILON));
        for value in &mut origin[..2] {
            *value *= sx;
        }
        for value in &mut origin[2..4] {
            *value *= sy;
        }
        let mut from = affine::decompose(origin)?;
        let to = affine::decompose(settled.map(f64::from))?;
        from[4] = affine::angle_near(from[4], to[4]);
        let mut initial_velocity = self.origin.velocity.unwrap_or([0.0; 6]);
        initial_velocity[2] *= sx;
        initial_velocity[3] *= sy;
        initial_velocity[5] *= sy;
        let (progress, speed) = self.progress;
        let (drift, impulse) = self.momentum;
        let channels = std::array::from_fn(|i| to[i] + ((from[i] - to[i]) * progress + initial_velocity[i] * drift) / MOTION_UNIT);
        let velocity = std::array::from_fn(|i| ((from[i] - to[i]) * speed + initial_velocity[i] * impulse) / MOTION_UNIT);
        let matrix = if progress == MOTION_UNIT && drift == 0.0 { origin } else { affine::compose(channels) };
        Some((matrix.map(|value| value as f32), velocity))
    }
}

#[derive(Default)]
pub(super) struct LayoutMotions {
    entries: DenseProjected<LayoutFlip>,
    expired: Vec<NodeId>,
}

impl LayoutMotions {
    pub(super) fn get(&self, node: NodeId) -> Option<LayoutFlip> {
        self.entries.get(node).copied()
    }

    pub(super) fn project(
        &mut self,
        tree: &Tree,
        layout: &LayoutKernel,
        delta: &TreeDelta,
        now: Option<f64>,
        presented: impl Fn(NodeId) -> Option<PresentedGeometry>,
    ) -> Option<Duration> {
        self.entries.begin();
        if let Some(now) = now {
            self.fly_matches(tree, layout, delta, now, presented);
        }
        self.expired.extend(self.entries.iter().filter_map(|(node, flip)| {
            let expired = !tree.is_live(node)
                || delta.animations.get(&node).is_some_and(|change| change.animation == Animation::None)
                || now.is_none_or(|time| flip.rest_at(time).is_none());
            expired.then_some(node)
        }));
        for node in self.expired.drain(..) {
            self.entries.remove(node);
        }
        let now = now?;
        for (node, from, target) in layout.layout_motion_changes() {
            let transaction = delta.animations.get(&node);
            let animation = transaction.map_or_else(|| tree.visual(node).layout_animation, |change| change.animation);
            if animation == Animation::None || !tree.is_live(node) {
                continue;
            }
            let mut track = self.get(node).map_or_else(|| FlipTrack::new(from), |pose| pose.track);
            track.retarget_with_velocity(target, now, animation, transaction.and_then(|change| change.velocity));
            let flip = track.rest_at(now).map(|_| LayoutFlip {
                track,
                target,
                scale_content: tree.scales_layout_animation(node),
                presented: None,
            });
            self.entries.set(node, flip);
        }
        self.entries.iter().filter_map(|(_, flip)| Duration::try_from_secs_f64(flip.rest_at(now)?).ok()).min()
    }

    fn fly_matches(
        &mut self,
        tree: &Tree,
        layout: &LayoutKernel,
        delta: &TreeDelta,
        now: f64,
        presented: impl Fn(NodeId) -> Option<PresentedGeometry>,
    ) {
        if delta.matched_departures.is_empty() || delta.created.is_empty() {
            return;
        }
        let mut departing = FxHashMap::default();
        for (node, bounds) in layout.previous_layouts() {
            if let Some(key) = delta.matched_departures.get(&node) {
                let pose = (self.get(node), presented(node), bounds);
                departing.entry(*key).and_modify(|entry| *entry = None).or_insert(Some(pose));
            }
        }
        for &node in &delta.created {
            let Some(key) = tree.visual(node).matched_geometry.filter(|_| tree.is_live(node)) else { continue };
            let Some(Some((track, presented, previous))) = departing.remove(&key) else { continue };
            let Some(target) = layout.geometry(node).map(|geometry| geometry.rect) else { continue };
            let authored = tree.visual(node).layout_animation;
            let animation = delta
                .animations
                .get(&node)
                .map_or_else(|| if authored.is_animated() { authored } else { Animation::snappy() }, |transaction| transaction.animation);
            if animation == Animation::None {
                continue;
            }
            let explicit = delta.animations.get(&node).and_then(|change| change.velocity);
            let fallback = track.map(|entry| entry.track.translation_velocity(now));
            let presented = presented.map(|mut geometry| {
                let mut velocity = geometry.velocity.unwrap_or([0.0; 6]);
                if let Some(Vec2 { x, y }) = explicit.or(fallback.filter(|_| geometry.velocity.is_none())) {
                    velocity[..2].copy_from_slice(&[f64::from(x), f64::from(y)]);
                }
                geometry.velocity = velocity.iter().any(|&component| component != 0.0).then_some(velocity);
                PresentedMotion::new(geometry, now, animation)
            });
            let mut track = track.map_or_else(|| FlipTrack::new(previous), |track| track.track);
            track.retarget_with_velocity(target, now, animation, explicit.or(fallback));
            let flip = LayoutFlip { track, target, scale_content: tree.scales_layout_animation(node), presented };
            if flip.rest_at(now).is_some() {
                self.entries.insert(node, flip);
            }
        }
    }

    pub(super) fn commit(&mut self) {
        self.entries.commit();
    }

    pub(super) fn rollback(&mut self) {
        self.entries.rollback();
    }
}
