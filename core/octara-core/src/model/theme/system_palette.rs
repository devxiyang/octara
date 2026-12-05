//! Parametric OKLCH palettes shared by the build script and custom themes.

use color::{ColorSpace, DisplayP3, Oklch, Srgb};
use serde::{Deserialize, Serialize};

use super::perceptual::{OklchColor, P3_LUMA, SRGB_LUMA, accent_offsets, accent_states, finite_or, map_to_gamut, oklch};
use super::{Color, Palette};

/// The appearance of a theme, used by light and dark style conditions.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize)]
pub enum ColorScheme {
    #[default]
    Light,
    Dark,
}

/// Contrast preference for semantic palettes and environment values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Contrast {
    #[default]
    Standard,
    Increased,
}

/// Parameters for deriving a complete semantic palette in OKLCH.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThemeSeed {
    pub scheme: ColorScheme,
    /// Neutral hue in degrees.
    pub neutral_hue: f32,
    /// Chroma of the neutral ramp, clamped to 0–0.1. Use zero for achromatic neutrals.
    pub neutral_chroma: f32,
    pub accent: OklchColor,
    pub contrast: Contrast,
}

impl ThemeSeed {
    /// The standard seed used by the system palette for this appearance.
    pub const fn system(scheme: ColorScheme) -> Self {
        Self {
            scheme,
            neutral_hue: 270.0,
            neutral_chroma: 0.004,
            accent: match scheme {
                ColorScheme::Light => oklch(0.602765, 0.217712, 257.423_86),
                ColorScheme::Dark => oklch(0.624254, 0.205577, 255.486_11),
            },
            contrast: Contrast::Standard,
        }
    }

    pub(super) fn palette(self, display_p3: bool) -> Palette {
        if display_p3 { self.generate::<DisplayP3>(P3_LUMA) } else { self.generate::<Srgb>(SRGB_LUMA) }
    }

    fn generate<C: ColorSpace>(self, luma: [f64; 3]) -> Palette {
        let dark = self.scheme == ColorScheme::Dark;
        let increased = self.contrast == Contrast::Increased;
        let appearance = usize::from(dark);
        let hue = finite_or(self.neutral_hue, 270.0).rem_euclid(360.0);
        let chroma = finite_or(self.neutral_chroma, 0.0).clamp(0.0, 0.1);
        let swatch = |l, c, h| map_to_gamut::<C>(oklch(l, c, h)).convert::<Srgb>().with_alpha(1.0);
        let neutral = |l: [f32; 2], scale: [f32; 2]| swatch(l[appearance], chroma * scale[appearance], hue);

        let canvas = if dark { neutral([1.0, if increased { 0.12 } else { 0.22 }], [0.0, 0.75]) } else { Color::WHITE };
        let elevated = if dark { neutral([1.0, 0.295], [0.0, 1.25]) } else { canvas };
        let label = if increased { if dark { Color::WHITE } else { Color::BLACK } } else { neutral([0.262, 0.960], [1.5, 0.75]) };
        let label_secondary = if increased { neutral([0.385, 0.89], [2.5, 1.5]) } else { neutral([0.466, 0.795], [2.5, 1.5]) };
        let separator = if increased {
            label.with_alpha([0.22, 0.44][appearance])
        } else {
            neutral([0.430, 0.445], [2.25, 2.0]).with_alpha([0.11, 0.29][appearance])
        };
        let outline = if increased { label } else { neutral([0.572, 0.625], [3.0, 2.25]).with_alpha([0.90, 0.81][appearance]) };
        // The control edge remains visible on both host surfaces after linear-light blending.
        let control_border_alpha = if increased { [0.62, 0.72] } else { [0.39, 0.55] };
        let fill_selected = neutral([0.891, 0.385], [1.75, 1.75]);

        let offsets = |lightness, white_text| {
            if white_text && (0.11..0.88).contains(&lightness) {
                // The dark hover lifts toward the light, while both pressed states recede.
                if dark { [0.052, -0.077] } else { [-0.044, -0.102] }
            } else {
                accent_offsets(lightness, white_text)
            }
        };
        let ([accent, hover, pressed], white_text, accent_hue) = accent_states::<C>(self.accent, luma, offsets);
        let [accent_lightness, accent_chroma, _] = accent.convert::<Oklch>().components;
        let accent = accent.convert::<Srgb>().with_alpha(1.0);
        // Keep overlays visible on the host surface even when the accent reaches black or white.
        let tint_lightness = if dark { accent_lightness.max(0.50) } else { accent_lightness.min(0.81) };
        let accent_tint = |lightness_delta: [f32; 2], chroma_scale: [f32; 2], alpha: [f32; 2]| {
            swatch((tint_lightness + lightness_delta[appearance]).clamp(0.0, 1.0), accent_chroma * chroma_scale[appearance], accent_hue)
                .with_alpha(alpha[appearance])
        };

        Palette {
            canvas,
            surface: neutral([0.974, 0.255], [0.75, 1.0]),
            elevated,
            fill: neutral([0.949, 0.325], [1.0, 1.25]),
            fill_hover: neutral([0.925, 0.355], [1.25, 1.5]),
            fill_pressed: fill_selected,
            fill_selected,
            label,
            label_secondary,
            label_tertiary: neutral([0.554, 0.685], [2.5, 1.75]),
            label_quaternary: neutral([0.650, 0.574], [2.75, 2.0]),
            border: neutral([0.395, 0.510], [2.5, 2.0]).with_alpha([0.16, 0.32][appearance]),
            separator,
            outline,
            accent,
            accent_hover: hover.convert::<Srgb>().with_alpha(1.0),
            accent_pressed: pressed.convert::<Srgb>().with_alpha(1.0),
            on_accent: if white_text { Color::WHITE } else { Color::BLACK },
            focus: if dark || tint_lightness < accent_lightness { accent_tint([0.0, 0.045], [1.0, 0.83], [1.0, 1.0]) } else { accent },
            selection: accent_tint([0.092, -0.058], [0.75, 0.75], [0.27, 0.35]),
            info: accent,
            success: swatch([0.565, 0.765][appearance], [0.150, 0.167][appearance], 148.0),
            warning: swatch([0.582, 0.796][appearance], [0.140, 0.154][appearance], [66.0, 72.0][appearance]),
            danger: swatch([0.556, 0.715][appearance], [0.195, 0.165][appearance], [25.0, 22.0][appearance]),
            accent_subtle: accent_tint([0.141, -0.111], [0.67, 0.64], [0.18, 0.28]),
            accent_border: accent_tint([0.022, -0.016], [0.81, 0.79], [0.48, 0.55]),
            recessed: neutral([0.951, if increased { 0.0 } else { 0.195 }], [1.0, 0.75]),
            control_surface: if dark { neutral([1.0, 0.282], [0.0, 1.25]) } else { canvas },
            control_border: neutral([0.35, 0.66], [2.5, 2.25]).with_alpha(control_border_alpha[appearance]),
        }
    }
}
