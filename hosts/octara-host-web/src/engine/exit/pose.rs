//! Browser presentation matrices and their velocities at a handoff.

use js_sys::Float64Array;
use octara_core::model::motion::{Animation, PropClass, Track, affine};
use octara_core::model::style::Mat4;

#[derive(Clone, Copy)]
pub(in crate::engine) struct Pose {
    pub(super) matrix: Mat4,
    velocity: [f64; 16],
    pub(super) alpha: f64,
    pub(super) alpha_velocity: f64,
    origin: [f64; 2],
}

impl Pose {
    pub(super) fn read(values: Float64Array) -> Self {
        // JavaScript packs the column-major matrix, its derivative, alpha and the viewport origin.
        let mut data = [0.0; 36];
        values.copy_to(&mut data);
        let finite = |value: f64| if value.is_finite() { value } else { 0.0 };
        Self {
            matrix: std::array::from_fn(|column| std::array::from_fn(|row| data[column * 4 + row] as f32)),
            velocity: std::array::from_fn(|index| finite(data[index + 16])),
            alpha: finite(data[32]),
            alpha_velocity: finite(data[33]),
            origin: [data[34], data[35]],
        }
    }

    pub(super) fn movement(self, target: Self, now: f64, curve: Animation) -> Option<[Track; 6]> {
        let mut from = affine::decompose(flatten(self.matrix)?)?;
        let to = affine::decompose(flatten(target.matrix)?)?;
        let velocity = self.channel_velocity(from);
        from[0] += self.origin[0] - target.origin[0];
        from[1] += self.origin[1] - target.origin[1];
        from[4] = affine::angle_near(from[4], to[4]);
        let classes = [PropClass::Spatial, PropClass::Spatial, PropClass::Factor, PropClass::Factor, PropClass::Angle, PropClass::Factor];
        Some(std::array::from_fn(|i| {
            let mut track = Track::new(from[i]);
            track.retarget_with_velocity(to[i], velocity[i], now, curve, classes[i]);
            track
        }))
    }

    fn channel_velocity(self, from: [f64; 6]) -> [f64; 6] {
        const STEP: f64 = 0.0001;
        let matrix = self.matrix.as_flattened();
        let sampled = [0, 1, 4, 5, 12, 13].map(|i| f64::from(matrix[i]) + self.velocity[i] * STEP);
        let Some(mut future) = affine::decompose(sampled) else { return [0.0; 6] };
        future[4] = affine::angle_near(future[4], from[4]);
        std::array::from_fn(|i| (future[i] - from[i]) / STEP)
    }

    pub(super) fn drift(self, elapsed: f64) -> Mat4 {
        let distance = elapsed * (1.0 - elapsed / 0.14).max(0.0).powi(2);
        if let Some(from) = flatten(self.matrix).and_then(affine::decompose) {
            let velocity = self.channel_velocity(from);
            return lift(affine::compose(std::array::from_fn(|i| from[i] + velocity[i] * distance)));
        }
        self.matrix
    }
}

fn flatten(matrix: Mat4) -> Option<[f64; 6]> {
    let [[a, b, e, f], [c, d, g, h], depth, [x, y, z, w]] = matrix;
    (e == 0.0 && f == 0.0 && g == 0.0 && h == 0.0 && z == 0.0 && w == 1.0 && depth == [0.0, 0.0, 1.0, 0.0])
        .then_some([a, b, c, d, x, y].map(f64::from))
}

pub(super) fn lift([a, b, c, d, x, y]: [f64; 6]) -> Mat4 {
    [[a as f32, b as f32, 0.0, 0.0], [c as f32, d as f32, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [x as f32, y as f32, 0.0, 1.0]]
}

pub(super) fn compose(parent: Mat4, local: Mat4) -> Mat4 {
    std::array::from_fn(|column| std::array::from_fn(|row| (0..4).map(|i| parent[i][row] * local[column][i]).sum()))
}
