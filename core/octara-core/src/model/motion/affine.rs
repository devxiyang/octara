//! 2D affine channels shared by the matched-motion renderers.

use std::f64::consts::{PI, TAU};

/// Decomposes a column-major affine into x, y, scale x, scale y, angle, and shear.
pub fn decompose([a, b, c, d, x, y]: [f64; 6]) -> Option<[f64; 6]> {
    let sx = a.hypot(b);
    if sx <= f64::EPSILON || ![a, b, c, d, x, y].into_iter().all(f64::is_finite) {
        return None;
    }
    Some([x, y, sx, (a * d - b * c) / sx, b.atan2(a), (a * c + b * d) / sx])
}

/// Returns the equivalent angle that takes the shortest arc from the origin.
pub fn angle_near(angle: f64, origin: f64) -> f64 {
    origin + (angle - origin + PI).rem_euclid(TAU) - PI
}

pub fn compose([x, y, sx, sy, angle, shear]: [f64; 6]) -> [f64; 6] {
    let (sin, cos) = angle.sin_cos();
    [cos * sx, sin * sx, cos * shear - sin * sy, sin * shear + cos * sy, x, y]
}

/// Applies the derivative of affine composition to channel velocities.
pub fn matrix_velocity([_, _, sx, sy, angle, shear]: [f64; 6], [x, y, dsx, dsy, da, dh]: [f64; 6]) -> [f64; 6] {
    let (sin, cos) = angle.sin_cos();
    [
        cos * dsx - sin * sx * da,
        sin * dsx + cos * sx * da,
        cos * dh - sin * dsy - (sin * shear + cos * sy) * da,
        sin * dh + cos * dsy + (cos * shear - sin * sy) * da,
        x,
        y,
    ]
}
