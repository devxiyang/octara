//! Shared gamut mapping and perceptual contrast for build-time and runtime palettes.

use color::{ColorSpace, Oklch, OpaqueColor};

/// An opaque OKLCH color with lightness on a 0–1 scale and hue in degrees.
pub type OklchColor = OpaqueColor<Oklch>;

pub(super) const SRGB_LUMA: [f64; 3] = [0.212_672_9, 0.715_152_2, 0.072_175_0];
pub(super) const P3_LUMA: [f64; 3] = [0.228_982_959_480_578, 0.691_749_262_585_238, 0.079_267_777_934_182_9];
// Leave room for targets that round in-gamut colors to eight bits per channel.
const CONTROL_TEXT_CONTRAST: f64 = 60.5;

pub const fn oklch(lightness: f32, chroma: f32, hue: f32) -> OklchColor {
    OklchColor::new([lightness, chroma, hue])
}

/// Near the gamut endpoints, step toward the interior to keep the states distinct.
pub(super) fn accent_offsets(lightness: f32, white_text: bool) -> [f32; 2] {
    let direction = if lightness <= 0.08 || (!white_text && lightness < 0.92) { 1.0 } else { -1.0 };
    [0.04 * direction, 0.08 * direction]
}

pub(super) fn accent_states<C: ColorSpace>(
    accent: OklchColor,
    luma: [f64; 3],
    offsets: impl Fn(f32, bool) -> [f32; 2],
) -> ([OpaqueColor<C>; 3], bool, f32) {
    let [lightness, chroma, hue] = accent.components;
    let lightness = finite_or(lightness, 0.5).clamp(0.0, 1.0);
    let chroma = finite_or(chroma, 0.0).clamp(0.0, 0.5);
    let hue = finite_or(hue, 0.0).rem_euclid(360.0);

    let variants = |lightness: f32, white_text: bool| {
        let [hover, pressed] = offsets(lightness, white_text);
        [0.0, hover, pressed].map(|offset| map_to_gamut::<C>(oklch(lightness + offset, chroma, hue)))
    };
    let worst_contrast = |states: [OpaqueColor<C>; 3], white_text: bool| {
        let text_luminance = f64::from(u8::from(white_text));
        states.into_iter().map(|c| contrast_lc(text_luminance, display_luminance(c, luma)).abs()).fold(f64::INFINITY, f64::min)
    };
    let white_text = worst_contrast(variants(lightness, true), true) > worst_contrast(variants(lightness, false), false);
    let mut states = variants(lightness, white_text);
    if worst_contrast(states, white_text) < CONTROL_TEXT_CONTRAST {
        // Search toward the nearest end of the lightness range with the chosen text polarity.
        let (mut failing, mut passing) = (lightness, if white_text { 0.0 } else { 1.0 });
        states = variants(passing, white_text);
        for _ in 0..12 {
            let midpoint = failing.midpoint(passing);
            let candidate = variants(midpoint, white_text);
            if worst_contrast(candidate, white_text) >= CONTROL_TEXT_CONTRAST {
                passing = midpoint;
                states = candidate;
            } else {
                failing = midpoint;
            }
        }
    }

    (states, white_text, hue)
}

pub(super) fn finite_or(value: f32, default: f32) -> f32 {
    if value.is_finite() { value } else { default }
}

pub(super) fn map_to_gamut<C: ColorSpace>(color: OklchColor) -> OpaqueColor<C> {
    let rgb = color.convert::<C>();
    let in_gamut = |c: OpaqueColor<C>| c.components.iter().all(|value| (-1e-6..=1.0 + 1e-6).contains(value));
    if in_gamut(rgb) {
        return OpaqueColor::new(C::clip(rgb.components));
    }
    // Reduce chroma at constant hue and lightness until the target RGB channels fit.
    let [lightness, chroma, hue] = color.components;
    let (mut passing, mut failing) = (0.0_f32, chroma);
    for _ in 0..16 {
        let midpoint = passing.midpoint(failing);
        if in_gamut(oklch(lightness, midpoint, hue).convert::<C>()) {
            passing = midpoint;
        } else {
            failing = midpoint;
        }
    }
    let mapped = oklch(lightness, passing, hue).convert::<C>();
    OpaqueColor::new(C::clip(mapped.components))
}

pub(super) fn display_luminance<C>(color: OpaqueColor<C>, weights: [f64; 3]) -> f64 {
    color.components.into_iter().zip(weights).map(|(channel, weight)| f64::from(channel.clamp(0.0, 1.0)).powf(2.4) * weight).sum()
}

// Perceptual contrast from the published APCA 0.0.98G-4g equation.
// https://apcaw3.myndex.com/docs/APCA-W3-LaTeX.html
pub(super) fn contrast_lc(text_luminance: f64, background_luminance: f64) -> f64 {
    let soft_black = |y: f64| y + (0.022 - y).max(0.0).powf(1.414);
    let text = soft_black(text_luminance);
    let background = soft_black(background_luminance);
    if (background - text).abs() < 0.0005 {
        return 0.0;
    }
    let contrast = 1.14 * if background > text { background.powf(0.56) - text.powf(0.57) } else { background.powf(0.65) - text.powf(0.62) };
    if contrast.abs() < 0.1 { 0.0 } else { (contrast - 0.027 * contrast.signum()) * 100.0 }
}
