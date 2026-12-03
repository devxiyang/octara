//! Design tokens for surface treatment, interaction motion, density, and haptics.

use std::f32::consts::TAU;

use crate::model::backdrop::BackdropFilter;
use crate::model::motion::{Curve, Motion, Spring};

use super::{Color, ColorScheme, ColorToken, Theme};

/// How a themed surface is rendered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MaterialToken {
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

impl MaterialToken {
    /// Resolves the solid fallback and optional backdrop effect.
    pub fn resolve(self, theme: &Theme, reduced_transparency: bool, terminal: bool) -> MaterialStyle {
        if let Some(mut style) = theme.overlay.and_then(|overlay| overlay.material(self)) {
            style.fallback = style.fallback.with_alpha(1.0);
            if reduced_transparency || terminal {
                style.backdrop = None;
            }
            if !terminal {
                style.terminal_border = None;
            }
            return style;
        }
        use ColorToken::{Background, Surface, SurfaceElevated};
        let (fallback, glass) = match self {
            Self::Solid => (Background, None),
            Self::Surface => (Surface, None),
            Self::Elevated => (SurfaceElevated, None),
            Self::GlassThin => (Surface, Some((12.0, 0.28))),
            Self::GlassRegular => (SurfaceElevated, Some((20.0, 0.45))),
            Self::GlassThick => (SurfaceElevated, Some((32.0, 0.67))),
            Self::GlassChrome => (Surface, Some((25.0, 0.54))),
        };
        let fallback = theme.get(fallback).with_alpha(1.0);
        let backdrop = glass.filter(|_| !reduced_transparency && !terminal).map(|(radius, opacity)| {
            let mut filter = BackdropFilter::liquid_glass(radius);
            filter.tint = fallback.with_alpha(opacity);
            filter.highlight = if theme.scheme == ColorScheme::Dark { 0.35 } else { 0.25 };
            filter
        });
        let terminal_border = match (terminal, self) {
            (false, _) | (_, Self::Solid) => None,
            (_, Self::Surface | Self::Elevated) => Some(TerminalBorder::Single),
            _ => Some(TerminalBorder::Rounded),
        };
        MaterialStyle { fallback, backdrop, terminal_border }
    }
}

/// Default interaction curves that respect the host's motion preferences.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MotionToken {
    #[default]
    Instant,
    /// Brief motion for press feedback and small controls.
    Tactile,
    /// Direct motion for menus and popovers.
    Snappy,
    /// Controlled travel for sheets, disclosure, and rearrangement.
    Smooth,
    /// A short transition for color and opacity only.
    Color,
}

impl MotionToken {
    /// Resolves a token into the engine's velocity-preserving spring or color curve.
    pub fn resolve(self, scale: f32, reduced_motion: bool, terminal: bool) -> Motion {
        if terminal || !scale.is_finite() || scale <= 0.0 {
            return Motion::NONE;
        }
        if self == Self::Color {
            let fade = Curve::EaseOut(if reduced_motion { 0.12 } else { 0.12 * scale });
            return Motion { color: fade, opacity: fade, ..Motion::NONE };
        }
        if reduced_motion {
            return Motion::NONE;
        }
        let (stiffness, bounce) = match self {
            Self::Tactile => (650.0_f32, 0.0),
            Self::Snappy => (420.0, 0.04),
            Self::Smooth => (260.0, 0.0),
            Self::Instant | Self::Color => return Motion::NONE,
        };
        let duration = (TAU / stiffness.sqrt() * scale).max(f32::MIN_POSITIVE);
        Motion::all(Spring::new(duration, bounce).into())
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
