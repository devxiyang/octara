use kurbo::{Point, Vec2};
use skrifa::color::{Brush, Color, ColorStop, CompositeMode, Extend};

pub(super) type Pixel = [f32; 4];

fn decode(color: [u8; 4], opacity: f32) -> Pixel {
    let alpha = f32::from(color[3]) / 255.0 * opacity.clamp(0.0, 1.0);
    let linear = |channel| crate::pixels::srgb_to_linear(f32::from(channel) / 255.0) * alpha;
    [linear(color[0]), linear(color[1]), linear(color[2]), alpha]
}

pub(super) struct Paint {
    geometry: Geometry,
    stops: Vec<(f64, Pixel)>,
}

enum Geometry {
    Solid,
    Linear(Point, Vec2, Extend),
    Radial(Point, f64, Vec2, f64, Extend),
    Sweep(Point, f64, f64, Extend),
}

impl Paint {
    pub(super) fn new(brush: Brush<'_>, palette: &[Color], foreground: [u8; 4], uses_foreground: &mut bool) -> Option<Self> {
        let mut resolve = |index: u16, alpha: f32| {
            let color = if index == 0xffff {
                *uses_foreground = true;
                foreground
            } else {
                let color = palette.get(index as usize)?;
                [color.red, color.green, color.blue, color.alpha]
            };
            alpha.is_finite().then(|| decode(color, alpha))
        };
        let point = |p: skrifa::raw::types::Point<f32>| Point::new(f64::from(p.x), f64::from(p.y));
        let (geometry, stops): (_, &[ColorStop]) = match brush {
            Brush::Solid { palette_index, alpha } => {
                return Some(Self { geometry: Geometry::Solid, stops: vec![(0.0, resolve(palette_index, alpha)?)] });
            }
            Brush::LinearGradient { p0, p1, extend, color_stops } => {
                let p0 = point(p0);
                (Geometry::Linear(p0, point(p1) - p0, extend), color_stops)
            }
            Brush::RadialGradient { c0, r0, c1, r1, extend, color_stops } => {
                let c0 = point(c0);
                (Geometry::Radial(c0, f64::from(r0), point(c1) - c0, f64::from(r1 - r0), extend), color_stops)
            }
            Brush::SweepGradient { c0, start_angle, end_angle, extend, color_stops } => {
                (Geometry::Sweep(point(c0), f64::from(start_angle), f64::from(end_angle), extend), color_stops)
            }
        };
        if stops.is_empty() || stops.len() > 4096 {
            return None;
        }
        let stops = stops
            .iter()
            .map(|stop| Some((f64::from(stop.offset), resolve(stop.palette_index, stop.alpha)?)))
            .collect::<Option<Vec<_>>>()?;
        Some(Self { geometry, stops })
    }

    pub(super) fn at(&self, point: Point) -> Pixel {
        let (t, extend) = match self.geometry {
            Geometry::Solid => return self.stops[0].1,
            Geometry::Linear(start, axis, extend) => (((point - start).dot(axis) / axis.hypot2().max(1e-14)), extend),
            Geometry::Radial(start, r0, axis, dr, extend) => {
                let Some(t) = radial_parameter(point - start, r0, axis, dr) else { return [0.0; 4] };
                (t, extend)
            }
            Geometry::Sweep(center, start, end, extend) => {
                let p = point - center;
                let angle = (-p.y).atan2(p.x).to_degrees().rem_euclid(360.0);
                let delta = end - start;
                if delta == 0.0 {
                    return [0.0; 4];
                }
                ((angle - start) / delta, extend)
            }
        };
        if !t.is_finite() {
            return [0.0; 4];
        }
        let t = match extend {
            Extend::Pad => t.clamp(0.0, 1.0),
            Extend::Repeat => t.rem_euclid(1.0),
            Extend::Reflect => 1.0 - (t.rem_euclid(2.0) - 1.0).abs(),
            _ => return [0.0; 4],
        };
        let end = self.stops.partition_point(|stop| stop.0 <= t);
        let (lo, hi) = match end {
            0 => return self.stops[0].1,
            end if end == self.stops.len() => return self.stops[end - 1].1,
            end => (self.stops[end - 1], self.stops[end]),
        };
        let weight = ((t - lo.0) / (hi.0 - lo.0)) as f32;
        std::array::from_fn(|channel| lo.1[channel] + (hi.1[channel] - lo.1[channel]) * weight)
    }
}

fn radial_parameter(point: Vec2, r0: f64, axis: Vec2, dr: f64) -> Option<f64> {
    // Intersect the pixel with the family of circles C(t), r(t).
    let a = axis.hypot2() - dr * dr;
    let b = -2.0 * (point.dot(axis) + r0 * dr);
    let c = point.hypot2() - r0 * r0;
    let valid = |t: f64| t.is_finite() && r0 + t * dr >= 0.0;
    if a.abs() <= 1e-12 {
        let t = -c / b;
        return valid(t).then_some(t);
    }
    let discriminant = b * b - 4.0 * a * c;
    if discriminant < 0.0 {
        return None;
    }
    let q = -0.5 * (b + discriminant.sqrt().copysign(b));
    [q / a, c / q].into_iter().filter(|&t| valid(t)).max_by(f64::total_cmp)
}

pub(super) fn composite(dst: Pixel, src: Pixel, mode: CompositeMode) -> Pixel {
    use CompositeMode::*;
    let (s, d) = (src[3], dst[3]);
    let factors = match mode {
        Clear => (0.0, 0.0),
        Src => (1.0, 0.0),
        Dest => (0.0, 1.0),
        SrcOver => (1.0, 1.0 - s),
        DestOver => (1.0 - d, 1.0),
        SrcIn => (d, 0.0),
        DestIn => (0.0, s),
        SrcOut => (1.0 - d, 0.0),
        DestOut => (0.0, 1.0 - s),
        SrcAtop => (d, 1.0 - s),
        DestAtop => (1.0 - d, s),
        Xor => (1.0 - d, 1.0 - s),
        Plus => (1.0, 1.0),
        _ if s == 0.0 => return dst,
        _ if d == 0.0 => return src,
        _ => {
            let s_rgb = [src[0] / s, src[1] / s, src[2] / s];
            let d_rgb = [dst[0] / d, dst[1] / d, dst[2] / d];
            let blend = match mode {
                HslHue => set_lum(set_sat(s_rgb, saturation(d_rgb)), luminance(d_rgb)),
                HslSaturation => set_lum(set_sat(d_rgb, saturation(s_rgb)), luminance(d_rgb)),
                HslColor => set_lum(s_rgb, luminance(d_rgb)),
                HslLuminosity => set_lum(d_rgb, luminance(s_rgb)),
                _ => std::array::from_fn(|channel| blend_channel(d_rgb[channel], s_rgb[channel], mode)),
            };
            return [
                (1.0 - s) * dst[0] + (1.0 - d) * src[0] + s * d * blend[0],
                (1.0 - s) * dst[1] + (1.0 - d) * src[1] + s * d * blend[1],
                (1.0 - s) * dst[2] + (1.0 - d) * src[2] + s * d * blend[2],
                s + d * (1.0 - s),
            ];
        }
    };
    std::array::from_fn(|channel| (src[channel] * factors.0 + dst[channel] * factors.1).min(1.0))
}

fn blend_channel(d: f32, s: f32, mode: CompositeMode) -> f32 {
    use CompositeMode::*;
    let hard_light = |backdrop, source| {
        if source <= 0.5 { 2.0 * backdrop * source } else { 1.0 - 2.0 * (1.0 - backdrop) * (1.0 - source) }
    };
    match mode {
        Multiply => d * s,
        Screen => d + s - d * s,
        Overlay => hard_light(s, d),
        Darken => d.min(s),
        Lighten => d.max(s),
        ColorDodge if d == 0.0 => 0.0,
        ColorDodge if s == 1.0 => 1.0,
        ColorDodge => (d / (1.0 - s)).min(1.0),
        ColorBurn if d == 1.0 => 1.0,
        ColorBurn if s == 0.0 => 0.0,
        ColorBurn => 1.0 - ((1.0 - d) / s).min(1.0),
        HardLight => hard_light(d, s),
        SoftLight if s <= 0.5 => d - (1.0 - 2.0 * s) * d * (1.0 - d),
        SoftLight => {
            let curve = if d <= 0.25 { ((16.0 * d - 12.0) * d + 4.0) * d } else { d.sqrt() };
            d + (2.0 * s - 1.0) * (curve - d)
        }
        Difference => (d - s).abs(),
        Exclusion => d + s - 2.0 * d * s,
        _ => s,
    }
}

fn luminance([r, g, b]: [f32; 3]) -> f32 {
    0.3 * r + 0.59 * g + 0.11 * b
}

fn saturation([r, g, b]: [f32; 3]) -> f32 {
    r.max(g).max(b) - r.min(g).min(b)
}

fn set_lum(mut color: [f32; 3], lum: f32) -> [f32; 3] {
    let delta = lum - luminance(color);
    color = color.map(|value| value + delta);
    let low = color.into_iter().fold(f32::INFINITY, f32::min);
    let high = color.into_iter().fold(f32::NEG_INFINITY, f32::max);
    if low < 0.0 {
        color = color.map(|value| lum + (value - lum) * lum / (lum - low));
    }
    if high > 1.0 {
        color = color.map(|value| lum + (value - lum) * (1.0 - lum) / (high - lum));
    }
    color
}

fn set_sat(color: [f32; 3], sat: f32) -> [f32; 3] {
    let mut order = [0, 1, 2];
    order.sort_unstable_by(|&a, &b| color[a].total_cmp(&color[b]));
    let [low, mid, high] = order;
    let mut output = [0.0; 3];
    if color[high] > color[low] {
        output[mid] = (color[mid] - color[low]) * sat / (color[high] - color[low]);
        output[high] = sat;
    }
    output
}
