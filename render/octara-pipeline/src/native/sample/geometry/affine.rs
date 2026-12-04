//! Affine composition for logical paint and hit testing.

use octara_core::model::{
    geometry::{Point, Rect},
    style::Mat4,
};

pub(super) const IDENTITY: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

pub(in crate::native::sample) fn edges(rect: Rect) -> [f32; 4] {
    [rect.x, rect.y, rect.right(), rect.bottom()]
}

pub(in crate::native::sample) fn offset(rect: Rect, x: f32, y: f32) -> Rect {
    Rect::new(rect.x + x, rect.y + y, rect.w, rect.h)
}

pub(in crate::native::sample) fn matrix(m: Mat4) -> Option<[f32; 6]> {
    if m[0][3] != 0.0 || m[1][3] != 0.0 || !m[3][3].is_finite() || m[3][3] <= 0.0 {
        return None;
    }
    let w = m[3][3];
    Some([m[0][0] / w, m[0][1] / w, m[1][0] / w, m[1][1] / w, m[3][0] / w, m[3][1] / w])
}

pub(super) fn lift([xx, yx, xy, yy, x, y]: [f32; 6]) -> Mat4 {
    [[xx, yx, 0.0, 0.0], [xy, yy, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [x, y, 0.0, 1.0]]
}

pub(super) fn compose_3d(parent: Mat4, local: Mat4) -> Mat4 {
    local.map(|column| std::array::from_fn(|row| parent.iter().zip(column).map(|(basis, value)| basis[row] * value).sum()))
}

pub(in crate::native::sample) fn compose(p: [f32; 6], l: [f32; 6]) -> [f32; 6] {
    [
        p[0] * l[0] + p[2] * l[1],
        p[1] * l[0] + p[3] * l[1],
        p[0] * l[2] + p[2] * l[3],
        p[1] * l[2] + p[3] * l[3],
        p[0] * l[4] + p[2] * l[5] + p[4],
        p[1] * l[4] + p[3] * l[5] + p[5],
    ]
}

pub(in crate::native::sample) fn inverse(m: [f32; 6]) -> Option<[f32; 6]> {
    let det = f64::from(m[0]) * f64::from(m[3]) - f64::from(m[2]) * f64::from(m[1]);
    if det.abs() < 1.0e-12 || !m.into_iter().all(f32::is_finite) {
        return None;
    }
    let [a, b, c, d, x, y] = m.map(f64::from);
    let result = [d / det, -b / det, -c / det, a / det, (c * y - d * x) / det, (b * x - a * y) / det].map(|v| v as f32);
    result.into_iter().all(f32::is_finite).then_some(result)
}

pub(super) fn point(m: [f32; 6], pos: Point) -> Point {
    Point::new(m[0] * pos.x + m[2] * pos.y + m[4], m[1] * pos.x + m[3] * pos.y + m[5])
}

pub(in crate::native::sample) fn rect_bounds(m: [f32; 6], rect: Rect) -> Rect {
    let mut bounds = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    for pos in [
        Point::new(rect.x, rect.y),
        Point::new(rect.right(), rect.y),
        Point::new(rect.right(), rect.bottom()),
        Point::new(rect.x, rect.bottom()),
    ] {
        let pos = point(m, pos);
        bounds[0] = bounds[0].min(pos.x);
        bounds[1] = bounds[1].min(pos.y);
        bounds[2] = bounds[2].max(pos.x);
        bounds[3] = bounds[3].max(pos.y);
    }
    Rect::new(bounds[0], bounds[1], bounds[2] - bounds[0], bounds[3] - bounds[1])
}

pub(in crate::native::sample) fn union(left: Rect, right: Rect) -> Rect {
    if left.is_empty() {
        return right;
    }
    if right.is_empty() {
        return left;
    }
    let x = left.x.min(right.x);
    let y = left.y.min(right.y);
    Rect::new(x, y, left.right().max(right.right()) - x, left.bottom().max(right.bottom()) - y)
}

pub(super) fn tighten_clip(bounds: Rect, rect: Rect, m: [f32; 6], axes: [bool; 2]) -> Rect {
    let clipped = rect_bounds(m, rect);
    let x_axis_aligned = m[2] == 0.0;
    let y_axis_aligned = m[1] == 0.0;
    match axes {
        [true, true] => bounds.intersect(&clipped),
        [true, false] if x_axis_aligned => bounds.intersect(&Rect::new(clipped.x, bounds.y, clipped.w, bounds.h)),
        [false, true] if y_axis_aligned => bounds.intersect(&Rect::new(bounds.x, clipped.y, bounds.w, clipped.h)),
        _ => bounds,
    }
}
