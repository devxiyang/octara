//! Design tokens for surface treatment, interaction motion, density, and haptics.

use crate::model::backdrop::{BackdropFilter, OPAQUE_GLASS, resolve_glass_filter};

use super::{Color, ColorScheme, ColorToken, Theme};

/// How a themed surface is rendered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Material {
    /// An opaque surface at the base background level.
    #[default]
    Solid,
    /// A normal grouped surface.
    Surface,
    /// An opaque raised surface.
    Elevated,
    /// Light frosting for content that should stay visible.
    GlassThin,
    /// Balanced glass for popovers, menus, and dialogs.
    GlassRegular,
    /// Stronger frosting for surfaces that need more separation.
    GlassThick,
    /// Glass for toolbars and other persistent chrome.
    GlassChrome,
}

/// A terminal host's outline treatment for a material.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TerminalBorder {
    Single,
    Rounded,
}

/// Surface colors and effects resolved for the host's capabilities.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaterialStyle {
    /// Opaque surface color for hosts that cannot render the backdrop effect.
    pub fallback: Color,
    pub backdrop: Option<BackdropFilter>,
    pub terminal_border: Option<TerminalBorder>,
}

impl Material {
    pub const fn is_glass(self) -> bool {
        matches!(self, Self::GlassThin | Self::GlassRegular | Self::GlassThick | Self::GlassChrome)
    }

    /// Resolves the material for this theme and the host's glass opacity baseline.
    pub fn resolve(self, theme: &Theme, reduced_transparency: bool, host_glass_opacity: f32, terminal: bool) -> MaterialStyle {
        let mut style = theme.materials.get(self).unwrap_or_else(|| self.default_style(theme));
        style.fallback = style.fallback.with_alpha(1.0);
        let opacity = theme.effective_glass_opacity(host_glass_opacity);
        style.backdrop = style.backdrop.and_then(|filter| resolve_glass_filter(filter, opacity, reduced_transparency || terminal));
        if !terminal {
            style.terminal_border = None;
        }
        style
    }

    pub(crate) fn has_backdrop(self, theme: &Theme) -> bool {
        theme.materials.get(self).map_or_else(|| self.is_glass(), |style| style.backdrop.is_some())
    }

    pub(crate) fn opaque_glass_fallback(self, theme: &Theme, reduced_transparency: bool, host_glass_opacity: f32) -> Option<Color> {
        ((reduced_transparency || theme.effective_glass_opacity(host_glass_opacity) >= OPAQUE_GLASS) && self.has_backdrop(theme))
            .then(|| self.resolve(theme, false, host_glass_opacity, false).fallback)
    }

    fn default_style(self, theme: &Theme) -> MaterialStyle {
        use ColorToken::{Canvas, Elevated, Surface};
        let (fallback, glass) = match self {
            Self::Solid => (Canvas, None),
            Self::Surface => (Surface, None),
            Self::Elevated => (Elevated, None),
            Self::GlassThin => (Surface, Some((12.0, 0.28))),
            Self::GlassRegular => (Elevated, Some((20.0, 0.45))),
            Self::GlassThick => (Elevated, Some((32.0, 0.67))),
            Self::GlassChrome => (Surface, Some((25.0, 0.54))),
        };
        let fallback = theme.get(fallback).with_alpha(1.0);
        let backdrop = glass.map(|(radius, opacity)| {
            let mut filter = BackdropFilter::liquid_glass(radius);
            filter.tint = fallback.with_alpha(opacity);
            filter.highlight = if theme.scheme == ColorScheme::Dark { 0.12 } else { 0.10 };
            filter.chromatic = if theme.scheme == ColorScheme::Dark { 0.15 } else { 0.12 };
            filter
        });
        let terminal_border = match self {
            Self::Solid => None,
            Self::Surface | Self::Elevated => Some(TerminalBorder::Single),
            _ => Some(TerminalBorder::Rounded),
        };
        MaterialStyle { fallback, backdrop, terminal_border }
    }
}

/// A subtree's control heights, spacing steps, and gaps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Density {
    Compact,
    #[default]
    Default,
    Comfortable,
}

impl Density {
    /// Scales a spacing value or control height from its default density.
    pub const fn scale(self, value: f32) -> f32 {
        value
            * match self {
                Self::Compact => 0.8,
                Self::Default => 1.0,
                Self::Comfortable => 1.25,
            }
    }
}

/// Optional tactile feedback emitted by controls on supported devices.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HapticToken {
    /// A discrete selection or detent changed.
    Selection,
    /// A light impact from a control gesture.
    ImpactLight,
    /// A warning or rejected action.
    Warning,
}
