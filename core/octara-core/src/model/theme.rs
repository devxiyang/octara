//! Named theme values. Lengths are in logical pixels unless otherwise documented.

mod accent;
mod builtins;
mod colors;
mod inline;
mod pack;
mod palette_fields;
mod perceptual;
mod shape;
mod system_palette;
mod tokens;
mod typography;
mod viewport;

use std::sync::atomic::{AtomicU64, Ordering};

pub use colors::{
    Color, ColorExt, ColorStop, ColorToken, ColorValue, Fill, Gradient, GradientSpace, LinearGradient, MISSING, Palette, contrast,
    linear_color_stop, linear_gradient, over, p3, rgb,
};
pub use pack::{Materials, MotionDefaults, ThemePack};
pub use perceptual::{OklchColor, oklch};
pub use shape::{BoxShadow, ControlShape, Elevation, Elevations, RadiusToken, Shape};
pub use system_palette::{ColorScheme, Contrast, ThemeSeed};
pub use tokens::{Density, HapticToken, Material, MaterialStyle, TerminalBorder};
pub use typography::{Family, Font, TextScale, Typography, Weight};
pub use viewport::{Breakpoint, ResponsiveBreakpoint};

use inline::Inline;

#[cfg(test)]
mod seed_tests;
#[cfg(test)]
mod tests;

/// Layout measurements shared by a theme and its scoped overrides.
#[derive(Clone, Debug, PartialEq)]
pub struct Metrics {
    pub spacing: f32,
    pub density: Density,
    pub line_height: f32,
    pub control_shape: ControlShape,
    pub min_control_radius: f32,
    pub(crate) size_class_width: Option<f32>,
    concentric_radius: Option<f32>,
    radii: [f32; 9],
    breakpoints: [f32; 4],
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            spacing: 4.0,
            density: Density::Default,
            line_height: 1.25,
            control_shape: ControlShape::default(),
            min_control_radius: DEFAULT_MIN_CONTROL_RADIUS,
            size_class_width: None,
            concentric_radius: None,
            radii: [0.0, 2.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0, 32.0],
            breakpoints: [600.0, 840.0, 1200.0, 1600.0],
        }
    }
}

const DEFAULT_MIN_CONTROL_RADIUS: f32 = 6.0;

/// Inline values for everything a style can name.
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub name: &'static str,
    pub scheme: ColorScheme,
    pub palette: Palette,
    pub(crate) follows_system_color_scheme: bool,
    palette_overrides: u32,
    custom: Inline<(&'static str, Color), { Theme::CUSTOM_COLOR_CAPACITY }>,
    pub typography: Typography,
    pub metrics: Metrics,
    pub materials: Materials,
    glass_opacity: Option<f32>,
    glass_opacity_revision: u64,
    pub elevations: Elevations,
    pub motion: MotionDefaults,
}

impl Theme {
    /// The number of distinct app-defined colors a theme can store.
    pub const CUSTOM_COLOR_CAPACITY: usize = 16;
    /// Maximum shadow layers per token, in front-to-back order.
    pub const SHADOW_LAYER_CAPACITY: usize = 4;

    fn base(name: &'static str, scheme: ColorScheme, palette: Palette) -> Theme {
        Theme {
            name,
            scheme,
            palette,
            follows_system_color_scheme: false,
            palette_overrides: 0,
            custom: Inline::new(("", Color::TRANSPARENT)),
            typography: Typography::default(),
            metrics: Metrics::default(),
            materials: Materials::default(),
            glass_opacity: None,
            glass_opacity_revision: 0,
            elevations: Elevations::default(),
            motion: MotionDefaults::default(),
        }
    }

    /// Applies a typed set of application-level overrides.
    pub fn override_with(mut self, configure: impl FnOnce(&mut Self)) -> Self {
        configure(&mut self);
        self
    }

    // ---- reading ----

    /// Returns the token's color or [`MISSING`] for undefined tokens.
    pub fn get(&self, t: ColorToken) -> Color {
        self.try_get(t).unwrap_or(MISSING)
    }
    pub fn try_get(&self, t: ColorToken) -> Option<Color> {
        match t {
            ColorToken::Custom(name) => self.custom.as_slice().iter().find(|(n, _)| *n == name).map(|(_, c)| *c),
            t => self.palette.token(t),
        }
    }
    #[doc(hidden)]
    pub fn custom_color_names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.custom.as_slice().iter().map(|&(name, _)| name)
    }
    #[doc(hidden)]
    pub fn same_metrics(&self, other: &Self) -> bool {
        self.metrics == other.metrics && self.typography == other.typography && self.elevations == other.elevations
    }
    #[doc(hidden)]
    pub fn same_effect_tokens(&self, other: &Self) -> bool {
        self.materials == other.materials && self.glass_opacity == other.glass_opacity && self.motion == other.motion
    }

    /// The theme's explicit glass opacity, if it overrides the host baseline.
    pub fn glass_opacity(&self) -> Option<f32> {
        self.glass_opacity
    }

    /// Sets the glass opacity from clear to opaque. Non-finite values use clear glass.
    pub fn set_glass_opacity(&mut self, opacity: f32) {
        static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);
        self.glass_opacity_revision = NEXT_REVISION.fetch_add(1, Ordering::Relaxed);
        self.glass_opacity = Some(normalize_glass_opacity(opacity));
    }

    pub(crate) fn glass_opacity_revision(&self) -> u64 {
        self.glass_opacity_revision
    }

    pub(crate) fn effective_glass_opacity(&self, host_baseline: f32) -> f32 {
        self.glass_opacity.unwrap_or_else(|| normalize_glass_opacity(host_baseline))
    }

    /// Sets a fixed appearance while retaining customized colors.
    pub fn set_color_scheme(&mut self, scheme: ColorScheme) {
        self.follows_system_color_scheme = false;
        self.rebase_color_scheme(scheme);
    }

    pub(crate) fn resolve_system_color_scheme(&mut self, scheme: ColorScheme) {
        if self.follows_system_color_scheme {
            self.rebase_color_scheme(scheme);
        }
    }

    fn rebase_color_scheme(&mut self, scheme: ColorScheme) {
        if self.scheme == scheme {
            return;
        }
        let contrast = self.palette_contrast();
        let (previous_name, previous) = builtins::system_palette(self.scheme, contrast);
        let (next_name, mut next) = builtins::system_palette(scheme, contrast);
        for (index, token) in ColorToken::BUILTIN.into_iter().enumerate() {
            let color = self.get(token);
            let mask = 1 << index;
            if self.palette_overrides & mask != 0 || Some(color) != previous.token(token) {
                self.palette_overrides |= mask;
                next.set(token, color);
            }
        }
        self.scheme = scheme;
        self.palette = next;
        if self.name == previous_name {
            self.name = next_name;
        }
    }

    pub fn radius_of(&self, r: RadiusToken) -> f32 {
        self.metrics.radii[r as usize]
    }

    /// The nearest container's inner radius, or the ordinary medium radius outside a radius scope.
    pub fn concentric_radius(&self) -> f32 {
        self.metrics.concentric_radius.unwrap_or_else(|| self.radius_of(RadiusToken::Medium)).max(self.min_control_radius())
    }

    /// The minimum rounded control radius in this theme's layout units.
    pub fn min_control_radius(&self) -> f32 {
        self.metrics.min_control_radius.max(0.0)
    }

    pub fn density(&self) -> Density {
        self.metrics.density
    }

    /// Resolves spacing steps against the current density.
    pub fn spacing_step(&self) -> f32 {
        self.metrics.density.scale(self.metrics.spacing)
    }

    /// Duration multiplier for animations in this subtree.
    pub fn motion_scale(&self) -> f32 {
        self.motion.duration_scale
    }

    /// The outer shadows configured for a step.
    pub fn shadow_of(&self, s: Elevation) -> &[BoxShadow] {
        self.elevations.get(s)
    }

    /// An inner highlight for dark or glass surfaces.
    pub fn rim_highlight_of(&self, elevation: Elevation, material: Option<Material>) -> Option<Color> {
        let glass = material.is_some_and(|material| material.is_glass() || material.has_backdrop(self));
        if self.scheme == ColorScheme::Dark || glass {
            return self.elevations.rim_highlight(elevation).map(|color| color.resolve(self).0);
        }
        None
    }
    /// Font size, line height, and letter spacing of a text step.
    pub fn text_scale_of(&self, t: Font) -> TextScale {
        *self.typography.metric(t)
    }
    /// The minimum width of a size class (0 for `Compact`).
    pub fn breakpoint_width(&self, b: Breakpoint) -> f32 {
        match b {
            Breakpoint::Compact => 0.0,
            b => self.metrics.breakpoints[b as usize - 1],
        }
    }
    /// The size class of a window `width` wide.
    pub fn breakpoint_of(&self, width: f32) -> Breakpoint {
        Breakpoint::ALL.into_iter().rev().find(|b| width >= self.breakpoint_width(*b)).unwrap_or_default()
    }
    pub fn family(&self, f: Family) -> &'static str {
        match f {
            Family::Sans => self.typography.sans,
            Family::Mono => self.typography.mono,
            Family::Named(n) => n,
        }
    }

    // App-level theme overrides.

    /// Sets a token's color (built-in or custom).
    ///
    /// Panics when inserting more than [`Self::CUSTOM_COLOR_CAPACITY`] distinct custom tokens.
    #[track_caller]
    pub fn color(mut self, t: ColorToken, c: Color) -> Theme {
        self.set_color(t, c);
        self
    }
    #[track_caller]
    pub fn set_color(&mut self, t: ColorToken, c: Color) {
        match t {
            ColorToken::Custom(name) => {
                if let Some((_, value)) = self.custom.as_mut_slice().iter_mut().find(|(n, _)| *n == name) {
                    *value = c;
                } else {
                    assert!(self.custom.push((name, c)), "too many custom theme colors (maximum {})", Self::CUSTOM_COLOR_CAPACITY);
                }
            }
            t => {
                if let Some(index) = t.builtin_index() {
                    self.palette_overrides |= 1 << index;
                }
                self.palette.set(t, c);
            }
        }
    }
    /// Pixels per spacing step (default 4).
    pub fn spacing(mut self, px: f32) -> Theme {
        self.metrics.spacing = px;
        self
    }

    pub fn set_concentric_radius(&mut self, radius: RadiusToken, padding_steps: f32) {
        self.metrics.concentric_radius = Some(self.radius_of(radius) - padding_steps.max(0.0) * self.spacing_step());
    }

    /// Chooses how concentric control chrome is shaped in this theme scope.
    pub fn with_control_shape(mut self, shape: ControlShape) -> Self {
        self.metrics.control_shape = shape;
        self
    }

    /// Chooses a density for spacing and controls.
    pub fn with_density(mut self, density: Density) -> Self {
        self.metrics.density = density;
        self
    }

    pub fn radius(mut self, r: RadiusToken, px: f32) -> Theme {
        self.metrics.radii[r as usize] = px;
        self
    }
    /// Sets the shadow layers for an elevation.
    ///
    /// Panics if the iterator contains more than [`Self::SHADOW_LAYER_CAPACITY`] shadows.
    #[track_caller]
    pub fn shadow(mut self, s: Elevation, shadows: impl IntoIterator<Item = BoxShadow>) -> Theme {
        self.elevations.set(s, shadows);
        self
    }

    /// Sets the inner highlight color for an elevation.
    pub fn with_rim_highlight(mut self, elevation: Elevation, color: Option<ColorValue>) -> Self {
        self.elevations.set_rim_highlight(elevation, color);
        self
    }
    pub fn text_scale(mut self, t: Font, scale: TextScale) -> Theme {
        *self.typography.metric_mut(t) = scale;
        self
    }
    /// The default line height as a multiple of the font size.
    pub fn line_height(mut self, ratio: f32) -> Theme {
        self.metrics.line_height = ratio;
        self
    }
    /// The minimum width of a size class (`Compact` is always 0).
    pub fn breakpoint(mut self, b: Breakpoint, px: f32) -> Theme {
        assert!(b != Breakpoint::Compact, "Compact starts at 0");
        self.metrics.breakpoints[b as usize - 1] = px;
        self
    }
    /// The sans-serif family (register its font data with `App::register_font`).
    pub fn font_sans(mut self, family: &'static str) -> Theme {
        self.typography.sans = family;
        self
    }
    pub fn font_mono(mut self, family: &'static str) -> Theme {
        self.typography.mono = family;
        self
    }
}

impl Default for Theme {
    /// The system theme, resolved against host preferences when used for a window.
    fn default() -> Theme {
        Self { follows_system_color_scheme: true, ..Self::system(ColorScheme::Light) }
    }
}

pub(crate) fn normalize_glass_opacity(opacity: f32) -> f32 {
    if opacity.is_finite() { opacity.clamp(0.0, 1.0) } else { 0.0 }
}
