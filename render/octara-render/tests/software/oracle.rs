use super::{complete, span};
use octara_core::model::{
    geometry::point,
    paint::{FillRule, LineCap, LineJoin, Path, PathStyle, Stroke, Transform},
};
use octara_render::{
    curves::{CURVE_FILL_EVEN_ODD, CurveBuf},
    frame::{
        CLIP_ROOT, DrawItem, DrawPayload, FrameWriter, QuadraticBezier, RamFrameWriter, Transform2D,
        assets::{AssetResolver, CpuAssetResolver, CurveChunk},
    },
};
use std::sync::Arc;

/// Independent oracle. It scans every curve and bisects roots on monotone
/// intervals with f64 de Casteljau evaluation. It uses no bands or sign masks.
fn winding(curves: &[QuadraticBezier], x: f64, y: f64) -> i32 {
    let point = |[x, y]: [f32; 2]| [f64::from(x), f64::from(y)];
    let mut winding = 0;
    for curve in curves {
        let [start, control, end] = [curve.start, curve.control, curve.end].map(point);
        let lerp = |a: [f64; 2], b: [f64; 2], t| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
        let evaluate = |t| lerp(lerp(start, control, t), lerp(control, end, t), t);
        let derivative = (start[1] - control[1]) - (control[1] - end[1]);
        let extremum = (start[1] - control[1]) / derivative;
        let split = if extremum > 0.0 && extremum < 1.0 { extremum } else { 0.0 };
        for (mut lo, mut hi) in [(0.0, split), (split, 1.0)] {
            let low_y = evaluate(lo)[1];
            let high_y = evaluate(hi)[1];
            if !(low_y.min(high_y) <= y && y < low_y.max(high_y)) {
                continue;
            }
            let ascending = low_y < high_y;
            for _ in 0..56 {
                let t = (lo + hi) * 0.5;
                if (evaluate(t)[1] < y) == ascending {
                    lo = t;
                } else {
                    hi = t;
                }
            }
            if evaluate((lo + hi) * 0.5)[0] > x {
                winding += if ascending { 1 } else { -1 };
            }
        }
    }
    winding
}

pub(super) fn normalized_alpha(chunk: &CurveChunk, width: u32, height: u32) -> Vec<u8> {
    let [x0, y0, x1, y1] = chunk.range.bounds.map(f64::from);
    let mut alpha = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let mut count = 0;
            for row in 0..8 {
                for column in 0..8 {
                    let u = (f64::from(x) + (f64::from(column) + 0.5) / 8.0) / f64::from(width);
                    let v = (f64::from(y) + (f64::from(row) + 0.5) / 8.0) / f64::from(height);
                    count += usize::from(winding(&chunk.curves.curves, x0 + u * (x1 - x0), y0 + v * (y1 - y0)) != 0);
                }
            }
            alpha.push((count as f64 * 255.0 / 64.0).round() as u8);
        }
    }
    alpha
}

fn check(style: &PathStyle, path: &Path, dpi: f32) {
    let mut curves = CurveBuf::default();
    let range = curves.add_path(path, style, Transform::translate(0.27, 0.14)).expect("the fixture has a finite visible outline");
    let chunk = Arc::new(CurveChunk { curves, range });
    let mut resolver = CpuAssetResolver::default();
    let binding = resolver.resolve_curve(chunk.clone()).unwrap();
    let mut writer = RamFrameWriter::new([32.0 * dpi; 2], dpi);
    writer.push_transform(Transform2D::IDENTITY).unwrap();
    writer.push_draw(DrawItem::new(range.bounds, CLIP_ROOT, 0, u32::MAX, DrawPayload::Curve(binding.into()))).unwrap();
    span(&mut writer, 0, 1);
    let picture = complete(writer, &resolver.finish());

    let mut filled = 0;
    let mut edges = 0;
    for y in 0..picture.height() {
        for x in 0..picture.width() {
            let mut expected = 0;
            for j in 0..4 {
                for i in 0..4 {
                    let world_x = (f64::from(x) + (f64::from(i) + 0.5) * 0.25) / f64::from(dpi);
                    let world_y = (f64::from(y) + (f64::from(j) + 0.5) * 0.25) / f64::from(dpi);
                    let crossing = winding(&chunk.curves.curves, world_x, world_y);
                    expected +=
                        if range.flags & CURVE_FILL_EVEN_ODD == 0 { i32::from(crossing != 0) } else { i32::from(crossing % 2 != 0) };
                }
            }
            filled += usize::from(expected == 16);
            edges += usize::from(expected > 0 && expected < 16);
            let expected = (expected as f64 * 255.0 / 16.0).round() as u8;
            assert_eq!(picture.pixel(x, y).unwrap()[3], expected, "curve coverage at ({x}, {y}) and {dpi}x");
        }
    }
    assert!(filled > 5 && edges > 10, "the fixture must exercise both edge and interior coverage");
}

#[test]
fn software_slug_curves_match_the_independent_oracle_for_both_fill_rules() {
    let path = Path::new()
        .move_to(point(2.25, 4.34))
        .curve_to(point(25.31, 4.72), point(15.17, -3.08))
        .curve_to(point(24.38, 25.81), point(31.18, 13.52))
        .curve_to(point(3.71, 23.21), point(13.72, 31.19))
        .curve_to(point(2.25, 4.34), point(-3.24, 14.82))
        .close()
        .move_to(point(8.73, 10.13))
        .curve_to(point(19.39, 10.84), point(12.43, 6.31))
        .line_to(point(17.93, 18.38))
        .line_to(point(7.22, 17.19));
    for rule in [FillRule::NonZero, FillRule::EvenOdd] {
        check(&PathStyle::Fill(rule), &path, 1.0);
        check(&PathStyle::Fill(rule), &path, 1.5);
    }
}

#[test]
fn stroked_caps_match_the_oracle_without_leaking_horizontal_rays() {
    let plus = Path::new().move_to(point(12.0, 5.0)).line_to(point(12.0, 19.0)).move_to(point(5.0, 12.0)).line_to(point(19.0, 12.0));
    for cap in [LineCap::Butt, LineCap::Round] {
        let style = PathStyle::Stroke(Stroke { width: 1.75, cap, join: LineJoin::Round, ..Stroke::new(1.75) });
        check(&style, &plus, 2.0);
    }
}
