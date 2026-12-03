use crate::frame::{GRADIENT_SPACE_LINEAR, GRADIENT_SPACE_OKLCH, PackedColor, unpack_half4};
use crate::pixels::{linear_to_srgb, srgb_to_linear};
use color::{ColorSpace as _, Oklab};
use octara_core::model::image::ImageFrame;
use std::sync::OnceLock;

#[derive(Clone, Copy, Default)]
pub(super) struct Pixel([f32; 4]);

fn linear(channel: u8) -> f32 {
    static SRGB: OnceLock<[f32; 256]> = OnceLock::new();
    SRGB.get_or_init(|| std::array::from_fn(|value| srgb_to_linear(value as f32 / 255.0)))[channel as usize]
}

impl Pixel {
    pub(super) fn from_ink(ink: PackedColor) -> Self {
        Self(unpack_half4(ink))
    }

    fn from_rgba([r, g, b, a]: [u8; 4]) -> Self {
        let alpha = f32::from(a) / 255.0;
        Self([linear(r) * alpha, linear(g) * alpha, linear(b) * alpha, alpha])
    }

    pub(super) fn text_strength(self, contrast: f32, flags: u32) -> f32 {
        let [r, g, b, a] = self.0;
        let alpha = a.max(1e-5);
        let luma = ((r / alpha) * 0.2126 + (g / alpha) * 0.7152 + (b / alpha) * 0.0722).clamp(0.0, 1.0);
        let ppem = (flags >> crate::frame::TEXT_PPEM_SHIFT) as f32 / 256.0;
        let fade = ((42.0 - ppem) / 28.0).clamp(0.0, 1.0);
        let fade = fade * fade * (3.0 - 2.0 * fade);
        half::f16::from_f32((1.10 - 1.75 * luma.sqrt()) * contrast * fade).to_f32()
    }

    pub(super) fn scaled(self, scale: f32) -> Self {
        Self(self.0.map(|channel| channel * scale))
    }

    pub(super) fn add(self, next: Self) -> Self {
        Self(std::array::from_fn(|channel| self.0[channel] + next.0[channel]))
    }

    pub(super) fn multiply(self, tint: Self) -> Self {
        Self(std::array::from_fn(|channel| self.0[channel] * tint.0[channel]))
    }

    pub(super) fn mixed(self, next: Self, weight: f32) -> Self {
        self.scaled(1.0 - weight).add(next.scaled(weight))
    }

    pub(super) fn gradient(self, next: Self, t: f32, space: u32) -> Self {
        if t <= 0.0 {
            return self;
        }
        if t >= 1.0 {
            return next;
        }
        if space == GRADIENT_SPACE_LINEAR {
            return self.mixed(next, t);
        }
        let a = self.0[3];
        let b = next.0[3];
        let alpha = a + (b - a) * t;
        if alpha <= 0.0 {
            return Self::default();
        }
        let as_lab =
            |Self([r, g, b, alpha]): Self| Oklab::from_linear_srgb(if alpha > 0.0 { [r / alpha, g / alpha, b / alpha] } else { [0.0; 3] });
        let start = as_lab(self);
        let end = as_lab(next);
        let weight = b * t / alpha;
        let mut lab = std::array::from_fn(|i| start[i] + (end[i] - start[i]) * weight);
        if space == GRADIENT_SPACE_OKLCH {
            let c0 = start[1].hypot(start[2]);
            let c1 = end[1].hypot(end[2]);
            let mut h0 = if c0 > 1e-5 { start[2].atan2(start[1]) } else { 0.0 };
            let h1 = if c1 > 1e-5 { end[2].atan2(end[1]) } else { h0 };
            if c0 <= 1e-5 {
                h0 = h1;
            }
            let delta = (h1 - h0 + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
            let (sin, cos) = (h0 + delta * t).sin_cos();
            let chroma = c0 + (c1 - c0) * weight;
            lab[1] = chroma * cos;
            lab[2] = chroma * sin;
        }
        let [r, g, b] = Oklab::to_linear_srgb(lab);
        Self([r * alpha, g * alpha, b * alpha, alpha])
    }

    pub(super) fn over(self, destination: Self) -> Self {
        self.add(destination.scaled(1.0 - self.0[3]))
    }

    pub(super) fn sdr(self) -> Self {
        let [r, g, b, alpha] = self.0;
        if alpha <= 0.0 {
            return Self::default();
        }
        let in_gamut = |rgb: [f32; 3]| rgb.into_iter().all(|component| (0.0..=1.0).contains(&component));
        if [r, g, b].into_iter().all(|component| (0.0..=alpha).contains(&component)) {
            return self;
        }
        let rgb = [r / alpha, g / alpha, b / alpha];
        let [l, a, b] = Oklab::from_linear_srgb(rgb);
        if l <= 0.0 {
            return Self([0.0, 0.0, 0.0, alpha]);
        }
        if l >= 1.0 {
            return Self([alpha; 4]);
        }
        let clip = |rgb: [f32; 3]| rgb.map(|component| component.clamp(0.0, 1.0));
        let within_jnd = |lab: [f32; 3], clipped| {
            let mapped = Oklab::from_linear_srgb(clipped);
            lab.into_iter().zip(mapped).map(|(a, b)| (a - b) * (a - b)).sum::<f32>() <= 0.02 * 0.02
        };
        let clipped = clip(rgb);
        let with_alpha = |[r, g, b]: [f32; 3]| Self([r * alpha, g * alpha, b * alpha, alpha]);
        if within_jnd([l, a, b], clipped) {
            return with_alpha(clipped);
        }
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..13 {
            let mid = (lo + hi) * 0.5;
            let candidate = [l, a * mid, b * mid];
            let rgb = Oklab::to_linear_srgb(candidate);
            if in_gamut(rgb) || within_jnd(candidate, clip(rgb)) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        with_alpha(clip(Oklab::to_linear_srgb([l, a * lo, b * lo])))
    }

    pub(super) fn straight_rgba(self) -> [u8; 4] {
        let [r, g, b, alpha] = self.0;
        let to_byte = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        let a = to_byte(alpha);
        if a == 0 {
            return [0; 4];
        }
        let [r, g, b] = [r, g, b].map(|value| to_byte(linear_to_srgb((value / alpha).clamp(0.0, 1.0))));
        [r, g, b, a]
    }
}

pub(super) fn text_coverage(coverage: f32, strength: f32) -> f32 {
    if coverage <= 0.0 || coverage >= 1.0 || strength == 0.0 {
        return coverage;
    }
    coverage * (1.0 + strength.max(0.0)) / (1.0 + (-strength).max(0.0) + strength * coverage)
}

/// Clamp-to-edge bilinear filtering in premultiplied linear light.
pub(super) fn sample_image(image: &ImageFrame, uv: [f64; 2]) -> Pixel {
    if image.width == 0 || image.height == 0 {
        return Pixel::default();
    }
    let axis = |uv: f64, size: u32| {
        let pos = (uv * f64::from(size) - 0.5).clamp(0.0, f64::from(size - 1));
        let lo = pos.floor() as u32;
        (lo, (lo + 1).min(size - 1), pos.fract() as f32)
    };
    let (x0, x1, tx) = axis(uv[0], image.width);
    let (y0, y1, ty) = axis(uv[1], image.height);
    let pixel = |x: u32, y: u32| {
        let index = (y as usize * image.width as usize + x as usize) * 4;
        Pixel::from_rgba(image.rgba[index..index + 4].try_into().expect("immutable RGBA image"))
    };
    let top = pixel(x0, y0).mixed(pixel(x1, y0), tx);
    let bottom = pixel(x0, y1).mixed(pixel(x1, y1), tx);
    top.mixed(bottom, ty)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_blue_overshoot_does_not_desaturate_the_primary() {
        let blue = Pixel([0.0, 0.0, 1.001, 1.0]);
        assert_eq!(blue.sdr().straight_rgba(), [0, 0, 255, 255]);
    }

    #[test]
    fn text_coverage_preserves_endpoints_and_lifts_dark_ink_more() {
        let black = Pixel::from_rgba([0, 0, 0, 255]).text_strength(1.0, 0);
        let white = Pixel::from_rgba([255; 4]).text_strength(1.0, 0);
        let translucent = Pixel::from_rgba([255, 255, 255, 64]).text_strength(1.0, 0);
        assert!((white - translucent).abs() < f32::EPSILON);
        assert!((black - 1.10).abs() < 0.001);
        assert!((white + 0.65).abs() < 0.001);
        for strength in [black * 2.0, black, white, 0.0] {
            assert_eq!(text_coverage(0.0, strength), 0.0);
            assert_eq!(text_coverage(1.0, strength), 1.0);
            let mut previous = 0.0;
            for step in 1..=255 {
                let raw = f32::from(step as u8) / 255.0;
                let corrected = text_coverage(raw, strength);
                assert!(corrected > previous);
                assert!((corrected - raw) * strength >= -f32::EPSILON);
                assert_eq!(text_coverage(raw, 0.0).to_bits(), raw.to_bits());
                previous = corrected;
            }
        }
        assert!(text_coverage(0.4, black) > text_coverage(0.4, white));
        let large = crate::frame::text_ppem_flags(42.0);
        assert_eq!(Pixel::from_rgba([0, 0, 0, 255]).text_strength(1.0, large), 0.0);
    }
}
