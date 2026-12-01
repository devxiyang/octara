//! Sparse motion tracks for changes to a transform's translation and scale.

use octara_model::{
    motion::{Curve, PropClass, Track},
    style::Transform3D,
};

#[derive(Clone, Debug)]
pub(super) struct TransformMotion {
    pose: Transform3D,
    translation: [Track; 3],
    scale: [Track; 3],
}

impl TransformMotion {
    pub(super) fn retarget(
        slot: &mut Option<Box<Self>>,
        previous: Option<Transform3D>,
        target: Option<Transform3D>,
        time: f64,
        curve: Curve,
    ) {
        if curve == Curve::Instant {
            *slot = None;
            return;
        }
        let identity = Transform3D::default().origin(target.or(previous).unwrap_or_default().origin);
        let from = previous.unwrap_or(identity);
        let to = target.unwrap_or(identity);
        if from.origin != to.origin || from.rotation != to.rotation || from.perspective.is_some() || to.perspective.is_some() {
            *slot = None;
            return;
        }
        let track = slot.get_or_insert_with(|| {
            Box::new(Self {
                pose: to,
                translation: from.translation.map(|value| Track::new(f64::from(value))),
                scale: from.scale.map(|value| Track::new(f64::from(value))),
            })
        });
        track.pose = to;
        for (axis, value) in track.translation.iter_mut().zip(to.translation) {
            axis.retarget(f64::from(value), time, curve, PropClass::Spatial);
        }
        for (axis, value) in track.scale.iter_mut().zip(to.scale) {
            axis.retarget(f64::from(value), time, curve, PropClass::Opacity);
        }
    }

    pub(super) fn sample(&self, time: f64, fallback: Option<Transform3D>) -> Option<Transform3D> {
        if self.rest_times().all(|rest| rest <= time) {
            return fallback;
        }
        Some(Transform3D {
            translation: self.translation.map(|axis| axis.value(time) as f32),
            scale: self.scale.map(|axis| axis.value(time) as f32),
            ..self.pose
        })
    }

    pub(super) fn rest_times(&self) -> impl Iterator<Item = f64> + '_ {
        self.translation.iter().chain(&self.scale).filter_map(|axis| axis.rest_at(0.0))
    }
}
