//! Gamut-aware accent derivation in OKLCH.

use color::{ColorSpace, DisplayP3, Oklch, Srgb};

use crate::model::window::WindowColorSpace;

use super::perceptual::{OklchColor, P3_LUMA, SRGB_LUMA, accent_offsets, accent_states, finite_or, map_to_gamut, oklch};
use super::{Color, ColorToken, Theme};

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
        let ([accent, hover, pressed], white_text, hue) = accent_states::<C>(accent, luma, accent_offsets);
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

#[cfg(test)]
mod tests {
    use super::super::perceptual::{contrast_lc, display_luminance};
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
