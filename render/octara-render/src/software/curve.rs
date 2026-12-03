use super::{
    SoftwareError,
    geometry::{Point, Rect, contains},
};
use crate::{
    curves::CURVE_FILL_EVEN_ODD,
    frame::{CurveBand, CurveDraw, CurveSpaceId, FrameView, QuadraticBezier, assets::FrameAssets},
};

#[derive(Clone, Copy)]
pub(super) struct Curve<'a> {
    pub(super) bounds: Rect,
    horizontal: &'a [CurveBand],
    curves: &'a [QuadraticBezier],
    indices: &'a [u32],
    even_odd: bool,
}

impl<'a> Curve<'a> {
    pub(super) fn resolve(draw: CurveDraw, frame: FrameView<'a>, assets: &'a FrameAssets) -> Result<Self, SoftwareError> {
        let (curves, bands, indices) = if draw.curve_space_id == CurveSpaceId::TRANSIENT {
            (frame.streams.curves, frame.streams.bands, frame.streams.curve_indices)
        } else {
            let chunk = assets.curve(draw.curve_space_id).ok_or(SoftwareError::MissingAsset("curve"))?;
            (chunk.curves.curves.as_slice(), chunk.curves.bands.as_slice(), chunk.curves.indices.as_slice())
        };
        let first = draw.first_band as usize;
        let count = draw.band_count as usize;
        let end = count.checked_mul(2).and_then(|count| first.checked_add(count));
        if end.is_none_or(|end| end > bands.len()) {
            return Err(SoftwareError::Malformed("curve band range exceeds its source"));
        }
        let horizontal = &bands[first..first + count];
        if horizontal.iter().any(|band| band.axis != 1) {
            return Err(SoftwareError::Malformed("horizontal curve bands must precede vertical curve bands"));
        }
        Ok(Self {
            bounds: draw.curve_bounds.map(f64::from),
            horizontal,
            curves,
            indices,
            even_odd: draw.fill_flags & CURVE_FILL_EVEN_ODD != 0,
        })
    }

    pub(super) fn point_at(self, uv: Point) -> Point {
        let [x0, y0, x1, y1] = self.bounds;
        [x0 + (x1 - x0) * uv[0], y0 + (y1 - y0) * uv[1]]
    }

    pub(super) fn contains(self, point: Point) -> bool {
        if self.horizontal.is_empty() || !contains(self.bounds, point) {
            return false;
        }
        let relative_y = (point[1] - self.bounds[1]) / (self.bounds[3] - self.bounds[1]);
        let band = self.horizontal[((relative_y * self.horizontal.len() as f64) as usize).min(self.horizontal.len() - 1)];
        let start = band.first_index as usize;
        let end = start + band.index_count as usize;
        let winding: i64 = self.indices[start..end].iter().map(|&index| crossings(self.curves[index as usize], point)).sum();
        if self.even_odd { winding % 2 != 0 } else { winding != 0 }
    }
}

/// Slug classifies eligible roots by the shifted y signs before solving.
/// Shared endpoints therefore use the same half-open convention even at tangencies.
fn crossings(curve: QuadraticBezier, [x, y]: Point) -> i64 {
    let [p0, p1, p2] = [curve.start, curve.control, curve.end].map(|p| [f64::from(p[0]) - x, f64::from(p[1]) - y]);
    let code = u32::from(p0[1] > 0.0) | (u32::from(p1[1] > 0.0) << 1) | (u32::from(p2[1] > 0.0) << 2);
    let first = (0x2e >> code) & 1 != 0;
    let second = (0x74 >> code) & 1 != 0;
    if !first && !second {
        return 0;
    }
    let a = p0[1] - 2.0 * p1[1] + p2[1];
    let b = p0[1] - p1[1];
    let discriminant = p1[1] * p1[1] - p0[1] * p2[1];
    if first && second && discriminant <= 0.0 {
        return 0;
    }
    let d = discriminant.max(0.0).sqrt();
    let (t1, t2) = if a.abs() <= b.abs() * 1.0e-12 {
        if b == 0.0 {
            return 0;
        }
        let t = p0[1] / (2.0 * b);
        (t, t)
    } else if b >= 0.0 {
        let q = b + d;
        (if q > 0.0 { p0[1] / q } else { 0.0 }, q / a)
    } else {
        let q = b - d;
        (q / a, p0[1] / q)
    };
    let crosses = |t: f64| {
        let t = t.clamp(0.0, 1.0);
        let u = 1.0 - t;
        u * u * p0[0] + 2.0 * u * t * p1[0] + t * t * p2[0] > 0.0
    };
    i64::from(second && crosses(t2)) - i64::from(first && crosses(t1))
}
