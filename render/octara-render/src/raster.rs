//! Analytic pixel coverage for a flattened glyph outline.

use kurbo::{BezPath, PathEl, Point};

/// Integrates oriented trapezoids into an R8 mask with a one-texel zero halo.
pub(crate) fn glyph_mask(path: &BezPath, [width, height]: [u32; 2]) -> Vec<u8> {
    let (width, height) = (width as usize, height as usize);
    let stride = width + 2;
    let mut differences = vec![0.0; (width + 1) * height];
    let mut start = Point::ORIGIN;
    let mut previous = start;
    kurbo::flatten(path, 1.0 / 32.0, |element| match element {
        PathEl::MoveTo(point) => {
            start = point;
            previous = point;
        }
        PathEl::LineTo(point) => {
            edge(&mut differences, width, height, previous, point);
            previous = point;
        }
        PathEl::ClosePath => edge(&mut differences, width, height, previous, start),
        _ => unreachable!("flattened path segment"),
    });
    let mut mask = vec![0; stride * (height + 2)];
    for (y, row) in differences.chunks_exact(width + 1).enumerate() {
        let mut coverage: f64 = 0.0;
        for (x, delta) in row[..width].iter().enumerate() {
            coverage += delta;
            mask[(y + 1) * stride + x + 1] = (coverage.abs().min(1.0) * 255.0).round() as u8;
        }
    }
    mask
}

fn edge(differences: &mut [f64], width: usize, height: usize, a: Point, b: Point) {
    if a.y == b.y {
        return;
    }
    let (top, bottom, sign) = if a.y < b.y { (a, b, 1.0) } else { (b, a, -1.0) };
    let slope = (bottom.x - top.x) / (bottom.y - top.y);
    let first = top.y.floor().max(0.0) as usize;
    let end = bottom.y.ceil().min(height as f64) as usize;
    for y in first..end {
        let lo_y = top.y.max(y as f64);
        let hi_y = bottom.y.min(y as f64 + 1.0);
        let height = (hi_y - lo_y) * sign;
        let x0 = top.x + (lo_y - top.y) * slope;
        let x1 = top.x + (hi_y - top.y) * slope;
        let (lo, hi) = (x0.min(x1), x0.max(x1));
        let first = lo.floor().clamp(0.0, width as f64) as usize;
        let last = hi.ceil().clamp(0.0, width as f64) as usize;
        let row = &mut differences[y * (width + 1)..][..width + 1];
        // The integral is constant in cells wholly to the left of the edge.
        row[0] += height;
        row[first] -= height;
        for x in first..last {
            let (a, b) = (lo - x as f64, hi - x as f64);
            let cut = if b - a < 1e-9 { a.clamp(0.0, 1.0) } else { (integral(b) - integral(a)) / (b - a) };
            let area = cut * height;
            row[x] += area;
            row[x + 1] -= area;
        }
    }
}

/// Antiderivative of clamp(x, 0, 1).
fn integral(x: f64) -> f64 {
    let rising = x.clamp(0.0, 1.0);
    0.5 * rising * rising + (x - 1.0).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::Shape;

    #[test]
    fn exact_half_pixel_coverage_and_zero_halo() {
        let path = kurbo::Rect::new(0.5, 0.0, 1.5, 1.0).to_path(0.0);
        let mask = glyph_mask(&path, [2, 1]);
        assert_eq!(mask, [0, 0, 0, 0, 0, 128, 128, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn analytic_diagonal_and_fractional_curve_agree_with_supersampling() {
        let mut path = BezPath::new();
        path.move_to((0.25, 0.25));
        path.line_to((2.25, 0.25));
        path.quad_to((1.75, 3.25), (0.25, 2.25));
        path.line_to((1.0, 1.0));
        path.close_path();
        let mask = glyph_mask(&path, [3, 3]);
        for y in 0..3 {
            for x in 0..3 {
                let mut filled = 0;
                for sy in 0..64 {
                    for sx in 0..64 {
                        let point = Point::new(x as f64 + (sx as f64 + 0.5) / 64.0, y as f64 + (sy as f64 + 0.5) / 64.0);
                        filled += usize::from(path.winding(point) != 0);
                    }
                }
                let expected = (filled as f64 * 255.0 / 4096.0).round() as u8;
                assert!(mask[(y + 1) * 5 + x + 1].abs_diff(expected) <= 4);
            }
        }
    }
}
