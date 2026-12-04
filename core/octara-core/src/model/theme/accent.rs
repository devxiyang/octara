//! Gamut-aware accent derivation in OKLCH.

use color::{ColorSpace, DisplayP3, Oklch, OpaqueColor, Srgb};

use crate::model::window::WindowColorSpace;

use super::{Color, ColorToken, Theme};

/// An opaque OKLCH color with lightness on a 0–1 scale and hue in degrees.
pub type OklchColor = OpaqueColor<Oklch>;

const SRGB_LUMA: [f64; 3] = [0.212_672_9, 0.715_152_2, 0.072_175_0];
const P3_LUMA: [f64; 3] = [0.228_982_959_480_578, 0.691_749_262_585_238, 0.079_267_777_934_182_9];
// Leave room for targets that round in-gamut colors to eight bits per channel.
const CONTROL_TEXT_CONTRAST: f64 = 60.5;

pub const fn oklch(lightness: f32, chroma: f32, hue: f32) -> OklchColor {
    OklchColor::new([lightness, chroma, hue])
}

impl Theme {
    /// Replaces one token with an opaque, gamut-mapped OKLCH color.
    pub fn oklch_color(self, token: ColorToken, color: OklchColor) -> Self {
        self.color(token, map_to_gamut::<Srgb>(color).with_alpha(1.0))
    }

    /// Builds an accent palette for sRGB, including a high-contrast foreground for its active states.
    pub fn with_accent(self, accent: OklchColor) -> Self {
        self.with_accent_in(accent, WindowColorSpace::Srgb)
    }

    /// Builds an accent palette for a window's output gamut, preserving hue and lightness during
    /// gamut mapping. Midtone accents may shift in lightness to achieve |Lc| ≥ 60 for control text.
    ///
    /// Display P3 colors use extended sRGB coordinates in the renderer's working space.
    pub fn with_accent_in(self, accent: OklchColor, color_space: WindowColorSpace) -> Self {
        match color_space {
            WindowColorSpace::Srgb => self.derive_accent::<Srgb>(accent, SRGB_LUMA),
            WindowColorSpace::DisplayP3Extended => self.derive_accent::<DisplayP3>(accent, P3_LUMA),
        }
    }

    fn derive_accent<C: ColorSpace>(mut self, accent: OklchColor, luma: [f64; 3]) -> Self {
        let [lightness, chroma, hue] = accent.components;
        let lightness = finite_or(lightness, 0.5).clamp(0.0, 1.0);
        let chroma = finite_or(chroma, 0.0).clamp(0.0, 0.5);
        let hue = finite_or(hue, 0.0).rem_euclid(360.0);

        let variants = |lightness: f32, white_text: bool| {
            // Near the gamut endpoints, step toward the interior to keep the states distinct.
            let direction = if lightness <= 0.08 || (!white_text && lightness < 0.92) { 1.0 } else { -1.0 };
            [0.0, 0.04, 0.08].map(|offset| map_to_gamut::<C>(oklch(lightness + direction * offset, chroma, hue)))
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

        let [accent, hover, pressed] = states;
        let [accent_lightness, accent_chroma, _] = accent.convert::<Oklch>().components;
        let surface_lightness = finite_or(self.get(ColorToken::Surface).convert::<Oklch>().components[0], 0.5).clamp(0.0, 1.0);
        let tint = |weight| {
            map_to_gamut::<C>(oklch(surface_lightness + (accent_lightness - surface_lightness) * weight, accent_chroma * weight, hue))
        };
        for (token, color) in [
            (ColorToken::Accent, accent),
            (ColorToken::AccentHover, hover),
            (ColorToken::AccentPressed, pressed),
            (ColorToken::AccentSubtle, tint(0.16)),
            (ColorToken::AccentBorder, tint(0.72)),
        ] {
            self.set_color(token, color.convert::<Srgb>().with_alpha(1.0));
        }
        self.set_color(ColorToken::OnAccent, if white_text { Color::WHITE } else { Color::BLACK });
        self
    }
}

fn finite_or(value: f32, default: f32) -> f32 {
    if value.is_finite() { value } else { default }
}

fn map_to_gamut<C: ColorSpace>(color: OklchColor) -> OpaqueColor<C> {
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

fn display_luminance<C>(color: OpaqueColor<C>, weights: [f64; 3]) -> f64 {
    color.components.into_iter().zip(weights).map(|(channel, weight)| f64::from(channel.clamp(0.0, 1.0)).powf(2.4) * weight).sum()
}

// Perceptual contrast from the published APCA 0.0.98G-4g equation.
// https://apcaw3.myndex.com/docs/APCA-W3-LaTeX.html
fn contrast_lc(text_luminance: f64, background_luminance: f64) -> f64 {
    let soft_black = |y: f64| y + (0.022 - y).max(0.0).powf(1.414);
    let text = soft_black(text_luminance);
    let background = soft_black(background_luminance);
    if (background - text).abs() < 0.0005 {
        return 0.0;
    }
    let contrast = 1.14 * if background > text { background.powf(0.56) - text.powf(0.57) } else { background.powf(0.65) - text.powf(0.62) };
    if contrast.abs() < 0.1 { 0.0 } else { (contrast - 0.027 * contrast.signum()) * 100.0 }
}

#[cfg(test)]
mod tests {
    use super::super::Color;
    use super::*;

    #[test]
    fn accent_states_meet_contrast_in_their_output_gamut() {
        for [l, c, h] in [[0.0, 0.0, 0.0], [0.50, 0.3, 251.0], [0.65, 0.35, 145.0], [0.9, 0.15, 100.0], [1.0, 0.0, 0.0]] {
            for (color_space, weights) in [(WindowColorSpace::Srgb, SRGB_LUMA), (WindowColorSpace::DisplayP3Extended, P3_LUMA)] {
                let theme = Theme::system(crate::model::theme::ColorScheme::Dark).with_accent_in(oklch(l, c, h), color_space);
                let text_luminance = if theme.get(ColorToken::OnAccent) == Color::WHITE { 1.0 } else { 0.0 };
                let contrast = |color: Color| {
                    let y = match color_space {
                        WindowColorSpace::Srgb => display_luminance(color.discard_alpha(), weights),
                        WindowColorSpace::DisplayP3Extended => display_luminance(color.convert::<DisplayP3>().discard_alpha(), weights),
                    };
                    contrast_lc(text_luminance, y).abs()
                };
                let states = [ColorToken::Accent, ColorToken::AccentHover, ColorToken::AccentPressed].map(|token| theme.get(token));
                assert_ne!(states[0], states[1]);
                assert_ne!(states[1], states[2]);
                for state in states {
                    assert!(contrast(state) >= 60.0);
                    if state.components[..3].iter().all(|channel| (0.0..=1.0).contains(channel)) {
                        let [r, g, b, a] = state.to_rgba8().to_u8_array();
                        assert!(contrast(Color::from_rgba8(r, g, b, a)) >= 60.0);
                    }
                }
            }
        }
    }

    #[test]
    fn accent_tints_and_p3_keep_their_perceptual_hue() {
        let accent = oklch(0.7, 0.28, 145.0);
        let srgb = Theme::system(crate::model::theme::ColorScheme::Light).with_accent(accent);
        let p3 = Theme::system(crate::model::theme::ColorScheme::Light).with_accent_in(accent, WindowColorSpace::DisplayP3Extended);
        let chroma = |theme: &Theme| theme.get(ColorToken::Accent).convert::<Oklch>().components[1];
        assert!(chroma(&p3) > chroma(&srgb));
        let subtle = srgb.get(ColorToken::AccentSubtle).convert::<Oklch>().components;
        let border = srgb.get(ColorToken::AccentBorder).convert::<Oklch>().components;
        assert!(subtle[1] < border[1]);
        assert!((subtle[2] - 145.0).abs() < 0.05);
        assert!((border[2] - 145.0).abs() < 0.05);
    }

    #[test]
    fn contrast_lc_matches_polarity_and_reference_endpoints() {
        assert!((contrast_lc(0.0, 1.0) - 106.04).abs() < 0.01);
        assert!((contrast_lc(1.0, 0.0) + 107.88).abs() < 0.01);
        assert_eq!(contrast_lc(0.5, 0.5), 0.0);
    }
}
