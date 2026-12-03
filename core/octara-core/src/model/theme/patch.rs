//! Scoped theme overrides.

use smallvec::SmallVec;

use super::{ColorScheme, ColorToken, ColorValue, Density, RadiusToken, Theme};

/// Overrides inherited theme values on an element and its descendants.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThemePatch {
    /// Selects light or dark styles while keeping inherited palette entries.
    pub scheme: Option<ColorScheme>,
    pub spacing: Option<f32>,
    pub density: Option<Density>,
    /// Inner radius available to descendants, in logical pixels.
    pub concentric_radius: Option<f32>,
    /// A surface radius token and its padding in theme spacing steps.
    pub concentric_tokens: Option<(RadiusToken, f32)>,
    /// Duration multiplier for motion tokens. Zero disables token motion.
    pub motion_scale: Option<f32>,
    /// Token references in these values resolve against the base theme before applying overrides.
    pub colors: SmallVec<[(ColorToken, ColorValue); 4]>,
    pub radius: SmallVec<[(RadiusToken, f32); 4]>,
    /// Replaces the inherited theme before applying the other overrides.
    pub base_theme: Option<Box<Theme>>,
}

impl ThemePatch {
    /// Starts a subtree with its own complete theme.
    pub fn scope(theme: Theme) -> Self {
        Self { base_theme: Some(Box::new(theme)), ..Self::default() }
    }

    pub fn scheme(mut self, scheme: ColorScheme) -> Self {
        self.scheme = Some(scheme);
        self
    }

    pub fn spacing(mut self, spacing: f32) -> Self {
        self.spacing = Some(spacing);
        self
    }

    pub fn density(mut self, density: Density) -> Self {
        self.density = Some(density);
        self
    }

    /// Passes the radius remaining after the container's padding to its descendants.
    pub fn concentric_radius(mut self, outer: f32, padding: f32) -> Self {
        self.concentric_radius = Some((outer - padding.max(0.0)).max(2.0));
        self.concentric_tokens = None;
        self
    }

    /// Derives the inner radius using this scope's resolved radius and density.
    pub fn concentric_tokens(mut self, radius: RadiusToken, padding_steps: f32) -> Self {
        self.concentric_tokens = Some((radius, padding_steps));
        self.concentric_radius = None;
        self
    }

    pub fn motion_scale(mut self, scale: f32) -> Self {
        self.motion_scale = Some(scale);
        self
    }

    pub fn color(mut self, token: ColorToken, value: impl Into<ColorValue>) -> Self {
        self.colors.push((token, value.into()));
        self
    }

    pub fn radius(mut self, token: RadiusToken, pixels: f32) -> Self {
        self.radius.push((token, pixels));
        self
    }

    /// Resolves this patch and reports custom tokens absent from its base theme.
    ///
    /// Panics if the result would exceed [`Theme::CUSTOM_COLOR_CAPACITY`] custom tokens.
    #[track_caller]
    pub fn resolve(&self, inherited: &Theme) -> (Theme, SmallVec<[&'static str; 4]>) {
        let base = self.base_theme.as_deref().unwrap_or(inherited);
        let mut theme = base.clone();
        let mut missing = SmallVec::new();
        theme.scheme = self.scheme.unwrap_or(base.scheme);
        theme.spacing = self.spacing.unwrap_or(base.spacing);
        theme.density = self.density.unwrap_or(base.density);
        theme.motion_scale = self.motion_scale.filter(|scale| scale.is_finite()).map(|scale| scale.max(0.0)).unwrap_or(base.motion_scale);
        for &(token, value) in &self.colors {
            let (color, name) = value.resolve(base);
            missing.extend(name);
            theme.set_color(token, color);
        }
        for &(token, pixels) in &self.radius {
            theme.radius[token as usize] = pixels;
        }
        theme.concentric_radius = self
            .concentric_radius
            .map(|radius| radius.max(2.0))
            .or_else(|| {
                self.concentric_tokens.map(|(radius, padding)| (theme.radius_of(radius) - padding.max(0.0) * theme.spacing_step()).max(2.0))
            })
            .or(base.concentric_radius);
        (theme, missing)
    }
}
