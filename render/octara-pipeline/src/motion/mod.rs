//! Analytic tracks for resolved visuals and settled geometry.

mod transform;

use octara_model::geometry::{Rect, Vec2};
use octara_model::motion::{Curve, FlipSample, FlipTrack, PropClass, Track};
use octara_model::style::{Ring, Visual};
use octara_model::theme::Color;
use octara_tree::NodeId;
use transform::TransformMotion;

#[derive(Clone, Debug)]
struct ColorTrack {
    components: [Track; 4],
    transparent: bool,
}

#[derive(Clone, Debug)]
struct RingMotion {
    ring: Ring,
    color: ColorTrack,
}

impl ColorTrack {
    fn new(color: Option<Color>) -> Self {
        let visible = color.filter(|color| color.components[3] > 0.0);
        Self {
            components: visible.unwrap_or(Color::TRANSPARENT).components.map(|part| Track::new(f64::from(part))),
            transparent: visible.is_none(),
        }
    }

    fn retarget(&mut self, color: Option<Color>, now: f64, curve: Curve) {
        let visible = color.filter(|color| color.components[3] > 0.0);
        let old = self.sample(now).unwrap_or(Color::TRANSPARENT);
        let next = visible.unwrap_or_else(|| old.with_alpha(0.0));
        if self.transparent
            && !self.moving(now)
            && let Some(color) = visible
        {
            self.components = color.with_alpha(0.0).components.map(|part| Track::new(f64::from(part)));
        }
        for (track, next) in self.components.iter_mut().zip(next.components) {
            track.retarget(f64::from(next), now, curve, PropClass::Color);
        }
        self.transparent = visible.is_none();
    }

    fn sample(&self, now: f64) -> Option<Color> {
        if self.transparent && !self.moving(now) {
            return None;
        }
        Some(Color::new(self.components.map(|part| part.value(now) as f32)))
    }

    fn moving(&self, now: f64) -> bool {
        self.components.iter().any(|track| track.moving(now))
    }

    fn rest_at(&self) -> impl Iterator<Item = f64> + '_ {
        self.components.iter().filter_map(|track| track.rest_at(0.0))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct NodeMotion {
    target: Rect,
    parent: Option<NodeId>,
    visual: Visual,
    position: FlipTrack,
    opacity: Track,
    fill: ColorTrack,
    border: ColorTrack,
    text: ColorTrack,
    ring: Option<Box<RingMotion>>,
    transition: Option<(u64, Track)>,
    transform: Option<Box<TransformMotion>>,
}

impl NodeMotion {
    pub(crate) fn updated(previous: Option<&Self>, target: TargetMotion, options: MotionOptions) -> Self {
        if let Some(previous) = previous {
            let mut previous = previous.clone();
            previous.retarget(target, options);
            previous
        } else {
            if let Some([scale, x, y]) = target.visual.enter_from
                && !options.reduced
                && target.visual.motion.layout != Curve::Instant
            {
                let mut entry = target.visual.transform.unwrap_or_default();
                entry.scale[0] *= scale;
                entry.scale[1] *= scale;
                entry.translation[0] += x;
                entry.translation[1] += y;
                let initial = TargetMotion { visual: Visual { transform: Some(entry), opacity: 0.0, ..target.visual }, ..target };
                let mut motion = Self::new(initial);
                motion.retarget(target, options);
                motion
            } else {
                Self::new(target)
            }
        }
    }

    fn new(target: TargetMotion) -> Self {
        let TargetMotion { bounds, parent, visual, transition } = target;
        Self {
            target: bounds,
            parent,
            visual,
            position: FlipTrack::new(bounds),
            opacity: Track::new(f64::from(visual.opacity)),
            fill: ColorTrack::new(visual.background),
            border: ColorTrack::new(Some(visual.border)),
            text: ColorTrack::new(Some(visual.text)),
            ring: visual.ring.map(|ring| Box::new(RingMotion { ring, color: ColorTrack::new(Some(ring.color)) })),
            transition: transition.map(|(key, _)| (key, Track::new(1.0))),
            transform: None,
        }
    }

    fn retarget(&mut self, value: TargetMotion, options: MotionOptions) {
        let TargetMotion { bounds, parent, visual, transition } = value;
        let MotionOptions { now, reduced, immediate_layout } = options;
        let curve = |class: PropClass, selected| if reduced { class.reduced(selected) } else { selected };
        let layout =
            if immediate_layout || parent != self.parent { Curve::Instant } else { curve(PropClass::Spatial, visual.motion.layout) };
        if self.target != bounds || parent != self.parent || (layout == Curve::Instant && visual.motion.layout != self.visual.motion.layout)
        {
            self.target = bounds;
            self.parent = parent;
            self.position.retarget(bounds, now, layout);
        }
        if self.visual.transform != visual.transform || (layout == Curve::Instant && self.transform.is_some()) {
            TransformMotion::retarget(&mut self.transform, self.visual.transform, visual.transform, now, layout);
        }
        if self.visual != visual {
            let color = curve(PropClass::Color, visual.motion.color);
            self.fill.retarget(visual.background, now, color);
            self.border.retarget(Some(visual.border), now, color);
            self.text.retarget(Some(visual.text), now, color);
            if self.visual.ring != visual.ring
                && let Some(ring) = visual.ring.or(self.visual.ring)
            {
                let track = self.ring.get_or_insert_with(|| Box::new(RingMotion { ring, color: ColorTrack::new(None) }));
                track.ring = ring;
                track.color.retarget(visual.ring.map(|ring| ring.color), now, color);
            }
            self.opacity.retarget(f64::from(visual.opacity), now, curve(PropClass::Opacity, visual.motion.opacity), PropClass::Opacity);
            self.visual = visual;
        }

        match transition {
            Some((key, animation)) if self.transition.is_some_and(|(previous, _)| previous != key) => {
                let mut track = Track::new(0.0);
                track.retarget(1.0, now, curve(PropClass::Opacity, animation), PropClass::Opacity);
                self.transition = Some((key, track));
            }
            Some((key, _)) if self.transition.is_none() => self.transition = Some((key, Track::new(1.0))),
            None => self.transition = None,
            _ => {}
        }
    }

    pub(crate) fn flip(&self, bounds: Rect, now: f64) -> Option<FlipSample> {
        let mut sample = self.position.sample(self.visual.motion.flip, self.target, now)?;
        if let Some(clip) = &mut sample.clip {
            clip.x = bounds.x;
            clip.y = bounds.y;
        }
        Some(sample)
    }

    pub(crate) fn translation(&self, now: f64) -> Vec2 {
        let bounds = self.position.bounds(now);
        Vec2::new(bounds.x - self.target.x, bounds.y - self.target.y)
    }

    pub(crate) fn layout_rest_at(&self, now: f64) -> Option<f64> {
        self.position.rest_at(now)
    }

    pub(crate) fn visual(&self, now: f64) -> Visual {
        Visual {
            transform: self.transform.as_ref().map_or(self.visual.transform, |motion| motion.sample(now, self.visual.transform)),
            opacity: self.opacity.value(now).clamp(0.0, 1.0) as f32,
            background: self.fill.sample(now),
            border: self.border.sample(now).unwrap_or(Color::TRANSPARENT),
            text: self.text.sample(now).unwrap_or(Color::TRANSPARENT),
            ring: self.ring.as_ref().and_then(|track| track.color.sample(now).map(|color| Ring { color, ..track.ring })),
            ..self.visual
        }
    }

    pub(crate) fn projects_transform(&self) -> bool {
        self.visual.transform.is_some() || self.transform.as_ref().is_some_and(|motion| motion.rest_times().next().is_some())
    }

    pub(crate) fn transition_progress(&self, now: f64) -> f32 {
        self.transition.map_or(
            1.0,
            |(_, track)| {
                if track.moving(now) { (track.value(now) as f32).clamp(0.0, 1.0_f32.next_down()) } else { 1.0 }
            },
        )
    }

    pub(crate) fn translation_only(&self, now: f64) -> bool {
        self.position.rest_at(now).is_some() && !self.position.resizing(now) && self.visual_rest_times().all(|rest| rest <= now)
    }

    pub(crate) fn rest_at(&self) -> Option<f64> {
        self.position.rest_at(0.0).into_iter().chain(self.visual_rest_times()).reduce(f64::max)
    }

    pub(crate) fn spring_rest_at(&self) -> Option<f64> {
        let motion = self.visual.motion;
        let layout = matches!(motion.layout, Curve::Spring(_))
            .then(|| {
                self.position.rest_at(0.0).into_iter().chain(self.transform.iter().flat_map(|track| track.rest_times())).reduce(f64::max)
            })
            .flatten();
        let color = matches!(motion.color, Curve::Spring(_))
            .then(|| {
                self.fill
                    .rest_at()
                    .chain(self.border.rest_at())
                    .chain(self.text.rest_at())
                    .chain(self.ring.iter().flat_map(|track| track.color.rest_at()))
                    .reduce(f64::max)
            })
            .flatten();
        let opacity = matches!(motion.opacity, Curve::Spring(_)).then(|| self.opacity.rest_at(0.0)).flatten();
        [layout, color, opacity].into_iter().flatten().reduce(f64::max)
    }

    fn visual_rest_times(&self) -> impl Iterator<Item = f64> + '_ {
        self.opacity
            .rest_at(0.0)
            .into_iter()
            .chain(self.fill.rest_at())
            .chain(self.border.rest_at())
            .chain(self.text.rest_at())
            .chain(self.ring.iter().flat_map(|track| track.color.rest_at()))
            .chain(self.transform.iter().flat_map(|motion| motion.rest_times()))
            .chain(self.transition.and_then(|(_, track)| track.rest_at(0.0)))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct TargetMotion {
    pub bounds: Rect,
    pub parent: Option<NodeId>,
    pub visual: Visual,
    pub transition: Option<(u64, Curve)>,
}

#[derive(Clone, Copy)]
pub(crate) struct MotionOptions {
    pub now: f64,
    pub reduced: bool,
    pub immediate_layout: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use octara_model::{
        style::Transform3D,
        theme::{MotionToken, Theme},
    };
    use octara_tree::{Tree, TreeId};

    #[test]
    fn tactile_scale_and_entry_are_sampled_without_layout_motion() {
        let tree = Tree::new(TreeId::new([3, 4], 1), Theme::light());
        let mut visual = tree.visual(tree.root());
        visual.motion = MotionToken::Tactile.resolve(1.0, false, false);
        let initial = TargetMotion { visual, bounds: Rect::new(10.0, 20.0, 60.0, 30.0), parent: None, transition: None };
        let options = MotionOptions { now: 0.0, reduced: false, immediate_layout: false };
        let rest = NodeMotion::updated(None, initial, options);
        visual.transform = Some(Transform3D::default().scale(0.97, 0.97, 1.0));
        let pressed = NodeMotion::updated(Some(&rest), TargetMotion { visual, ..initial }, options);
        let sample = pressed.visual(0.02).transform.unwrap().scale[0];
        assert!(sample > 0.97 && sample < 1.0);
        assert!(pressed.layout_rest_at(0.02).is_none());
        assert_eq!(pressed.visual(0.5).transform.unwrap().scale[0], 0.97);

        let entry = TargetMotion { visual: Visual { enter_from: Some([0.96, 0.0, -4.0]), ..initial.visual }, ..initial };
        let opened = NodeMotion::updated(None, entry, options);
        assert_eq!(opened.visual(0.0).opacity, 0.0);
        assert_eq!(opened.visual(0.0).transform.unwrap().translation[1], -4.0);
        assert_eq!(opened.visual(0.5).transform, None);
        let reduced = NodeMotion::updated(None, entry, MotionOptions { reduced: true, ..options });
        assert_eq!(reduced.visual(0.0).opacity, 1.0);
        assert_eq!(reduced.visual(0.0).transform, None);
    }

    #[test]
    fn transparent_color_track_interpolates_alpha_without_black_flash() {
        let snap = Curve::Spring(octara_model::motion::Spring::SNAP);
        let target = Color::new([0.8, 0.85, 0.9, 1.0]);
        let mut track = ColorTrack::new(Some(Color::TRANSPARENT));
        track.retarget(Some(target), 0.0, snap);
        let mid = track.sample(0.05).expect("animated color");
        assert!((mid.components[0] - 0.8).abs() < 1e-4);
        assert!((mid.components[1] - 0.85).abs() < 1e-4);
        assert!((mid.components[2] - 0.9).abs() < 1e-4);
        assert!(mid.components[3] > 0.0 && mid.components[3] < 1.0);

        track.retarget(Some(Color::TRANSPARENT), 0.5, snap);
        let fade_out = track.sample(0.55).expect("fading color");
        assert!((fade_out.components[0] - 0.8).abs() < 1e-4);
        assert!(fade_out.components[3] > 0.0 && fade_out.components[3] < 1.0);
    }
}
