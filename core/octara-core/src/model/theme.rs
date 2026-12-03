//! Named theme values. Lengths are in logical pixels unless otherwise documented.

mod accent;
mod builtins;
mod colors;
mod inline;
mod pack;
pub mod palette;
mod patch;
mod shape;
mod tokens;
mod typography;
mod viewport;

pub use accent::{OklchColor, oklch};
pub use colors::{
    Color, ColorExt, ColorScheme, ColorStop, ColorToken, ColorValue, Fill, Gradient, GradientSpace, LinearGradient, MISSING, contrast,
    linear_color_stop, linear_gradient, over, p3, rgb,
};
pub use pack::{ThemePack, ThemeTokenOverlay};
pub use patch::ThemePatch;
pub use shape::{BoxShadow, RadiusToken, ShadowToken};
pub use tokens::{Density, HapticToken, MaterialStyle, MaterialToken, MotionToken, TerminalBorder};
pub use typography::{Family, FontSizeToken, FontWeightToken, LeadingToken, TextScale};
pub use viewport::{Breakpoint, ContainerWidthToken, ResponsiveBreakpoint};

use inline::Inline;
use shape::tailwind_shadows;

#[cfg(test)]
mod tests;

/// Inline values for everything a style can name.
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub name: &'static str,
    pub scheme: ColorScheme,
    colors: [Color; ColorToken::BUILTIN.len()],
    custom: Inline<(&'static str, Color), { Theme::CUSTOM_COLOR_CAPACITY }>,
    /// Pixels per spacing step before density is applied (4 px by default).
    pub spacing: f32,
    density: Density,
    concentric_radius: Option<f32>,
    radius: [f32; 9],
    shadows: [shape::ShadowLayers; 8],
    text: [TextScale; 13],
    motion_scale: f32,
    overlay: Option<&'static ThemeTokenOverlay>,
    /// Default line height multiplier for numeric font sizes (1.25).
    pub line_height: f32,
    containers: [f32; 13],
    breakpoints: [f32; 4],
    pub font_sans: &'static str,
    pub font_mono: &'static str,
    /// Pixels per `rem` (16), for GPUI-style `rems(..)`.
    pub rem: f32,
}

impl Theme {
    /// The number of distinct app-defined colors a theme can store.
    pub const CUSTOM_COLOR_CAPACITY: usize = 16;
    /// Maximum shadow layers per token, in front-to-back order.
    pub const SHADOW_LAYER_CAPACITY: usize = 4;

    fn base(name: &'static str, scheme: ColorScheme, colors: [Color; ColorToken::BUILTIN.len()]) -> Theme {
        Theme {
            name,
            scheme,
            colors,
            custom: Inline::new(("", Color::TRANSPARENT)),
            spacing: 4.0,
            density: Density::Default,
            concentric_radius: None,
            radius: [0.0, 2.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0, 32.0],
            shadows: tailwind_shadows(),
            text: [
                TextScale::new(12.0, 16.0).with_tracking(0.04),
                TextScale::new(14.0, 20.0),
                TextScale::new(16.0, 24.0),
                TextScale::new(18.0, 28.0),
                TextScale::new(20.0, 28.0),
                TextScale::new(24.0, 32.0),
                TextScale::new(30.0, 36.0).with_tracking(-0.02),
                TextScale::new(36.0, 40.0).with_tracking(-0.02),
                TextScale::new(48.0, 48.0).with_tracking(-0.025),
                TextScale::new(60.0, 60.0).with_tracking(-0.025),
                TextScale::new(72.0, 72.0).with_tracking(-0.03),
                TextScale::new(96.0, 96.0).with_tracking(-0.03),
                TextScale::new(128.0, 128.0).with_tracking(-0.03),
            ],
            motion_scale: 1.0,
            overlay: None,
            line_height: 1.25,
            containers: [256.0, 288.0, 320.0, 384.0, 448.0, 512.0, 576.0, 672.0, 768.0, 896.0, 1024.0, 1152.0, 1280.0],
            breakpoints: [600.0, 840.0, 1200.0, 1600.0],
            font_sans: "system-ui",
            font_mono: "ui-monospace",
            rem: 16.0,
        }
    }

    // ---- reading ----

    /// Returns the token's color or [`MISSING`] for undefined tokens.
    pub fn get(&self, t: ColorToken) -> Color {
        self.try_get(t).unwrap_or(MISSING)
    }
    pub fn try_get(&self, t: ColorToken) -> Option<Color> {
        match t {
            ColorToken::Custom(name) => self.custom.as_slice().iter().find(|(n, _)| *n == name).map(|(_, c)| *c),
            t => t.builtin_index().map(|i| self.colors[usize::from(i)]),
        }
    }
    #[doc(hidden)]
    pub fn custom_color_names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.custom.as_slice().iter().map(|&(name, _)| name)
    }
    #[doc(hidden)]
    pub fn same_metrics(&self, other: &Self) -> bool {
        self.spacing == other.spacing
            && self.density == other.density
            && self.concentric_radius == other.concentric_radius
            && self.radius == other.radius
            && self.shadows == other.shadows
            && self.text == other.text
            && self.motion_scale == other.motion_scale
            && self.line_height == other.line_height
            && self.containers == other.containers
            && self.breakpoints == other.breakpoints
            && self.font_sans == other.font_sans
            && self.font_mono == other.font_mono
            && self.rem == other.rem
    }
    #[doc(hidden)]
    pub fn same_effect_tokens(&self, other: &Self) -> bool {
        self.overlay == other.overlay && self.motion_scale == other.motion_scale
    }

    pub fn radius_of(&self, r: RadiusToken) -> f32 {
        self.radius[r as usize]
    }

    /// The nearest container's inner radius, or the ordinary medium radius outside a radius scope.
    pub fn concentric_radius(&self) -> f32 {
        self.concentric_radius.unwrap_or_else(|| self.radius_of(RadiusToken::Md))
    }

    pub fn density(&self) -> Density {
        self.density
    }

    /// Resolves spacing steps against the current density.
    pub fn spacing_step(&self) -> f32 {
        self.density.scale(self.spacing)
    }

    /// Duration multiplier for motion tokens in this subtree.
    pub fn motion_scale(&self) -> f32 {
        self.motion_scale
    }

    /// Installs material and motion tokens supplied by a theme pack.
    pub fn with_token_overlay(mut self, overlay: &'static ThemeTokenOverlay) -> Self {
        self.overlay = Some(overlay);
        self
    }

    /// Resolves an interaction token while honoring the host's motion preferences.
    pub fn motion_of(&self, token: MotionToken, reduced_motion: bool, terminal: bool) -> crate::model::motion::Motion {
        if !reduced_motion
            && !terminal
            && self.motion_scale > 0.0
            && let Some(motion) = self.overlay.and_then(|overlay| overlay.motion(token))
        {
            return motion;
        }
        token.resolve(self.motion_scale, reduced_motion, terminal)
    }

    /// The shadows of a step.
    pub fn shadow_of(&self, s: ShadowToken) -> &[BoxShadow] {
        self.shadows[s as usize].as_slice()
    }
    /// Font size, line height, and letter spacing of a text step.
    pub fn text_scale_of(&self, t: FontSizeToken) -> TextScale {
        self.text[t as usize]
    }
    pub fn container_of(&self, c: ContainerWidthToken) -> f32 {
        self.containers[c as usize]
    }
    /// The minimum width of a size class (0 for `Compact`).
    pub fn breakpoint_width(&self, b: Breakpoint) -> f32 {
        match b {
            Breakpoint::Compact => 0.0,
            b => self.breakpoints[b as usize - 1],
        }
    }
    /// The size class of a window `width` wide.
    pub fn breakpoint_of(&self, width: f32) -> Breakpoint {
        Breakpoint::ALL.into_iter().rev().find(|b| width >= self.breakpoint_width(*b)).unwrap_or_default()
    }
    pub fn family(&self, f: Family) -> &'static str {
        match f {
            Family::Sans => self.font_sans,
            Family::Mono => self.font_mono,
            Family::Named(n) => n,
        }
    }

    // ---- building (Tailwind `@theme { --color-*: ..; --spacing: ..; .. }`) ----

    /// Sets a token's color (built-in or custom).
    ///
    /// Panics when inserting more than [`Self::CUSTOM_COLOR_CAPACITY`] distinct custom tokens.
    #[track_caller]
    pub fn color(mut self, t: ColorToken, c: Color) -> Theme {
        self.set_color(t, c);
        self
    }
    #[track_caller]
    fn set_color(&mut self, t: ColorToken, c: Color) {
        match t {
            ColorToken::Custom(name) => {
                if let Some((_, value)) = self.custom.as_mut_slice().iter_mut().find(|(n, _)| *n == name) {
                    *value = c;
                } else {
                    assert!(self.custom.push((name, c)), "too many custom theme colors (maximum {})", Self::CUSTOM_COLOR_CAPACITY);
                }
            }
            t => self.colors[usize::from(t.builtin_index().expect("built-in token"))] = c,
        }
    }
    /// Pixels per spacing step (default 4).
    pub fn spacing(mut self, px: f32) -> Theme {
        self.spacing = px;
        self
    }

    /// Chooses a density for spacing and controls.
    pub fn with_density(mut self, density: Density) -> Self {
        self.density = density;
        self
    }

    pub fn radius(mut self, r: RadiusToken, px: f32) -> Theme {
        self.radius[r as usize] = px;
        self
    }
    /// Replaces a shadow step (Tailwind v4 `--shadow-*`).
    ///
    /// Panics if the iterator contains more than [`Self::SHADOW_LAYER_CAPACITY`] shadows.
    #[track_caller]
    pub fn shadow(mut self, s: ShadowToken, shadows: impl IntoIterator<Item = BoxShadow>) -> Theme {
        self.shadows[s as usize] = shape::shadow_layers(shadows);
        self
    }
    pub fn text_scale(mut self, t: FontSizeToken, scale: TextScale) -> Theme {
        self.text[t as usize] = scale;
        self
    }
    /// The default line height as a multiple of the font size.
    pub fn line_height(mut self, ratio: f32) -> Theme {
        self.line_height = ratio;
        self
    }
    pub fn container(mut self, c: ContainerWidthToken, px: f32) -> Theme {
        self.containers[c as usize] = px;
        self
    }
    /// The minimum width of a size class (`Compact` is always 0).
    pub fn breakpoint(mut self, b: Breakpoint, px: f32) -> Theme {
        assert!(b != Breakpoint::Compact, "Compact starts at 0");
        self.breakpoints[b as usize - 1] = px;
        self
    }
    /// The sans-serif family (register its font data with `App::register_font`).
    pub fn font_sans(mut self, family: &'static str) -> Theme {
        self.font_sans = family;
        self
    }
    pub fn font_mono(mut self, family: &'static str) -> Theme {
        self.font_mono = family;
        self
    }
}

impl Default for Theme {
    fn default() -> Theme {
        Theme::light()
    }
}
