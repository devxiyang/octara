//! Authored and resolved lengths with optional containing-size terms.

use crate::model::{geometry::Edges, theme::Theme};

/// A length with theme units resolved. A percentage is expressed as a fraction of its basis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LayoutLength {
    Px(f32),
    Pct(f32),
    Calc { pct: f32, px: f32 },
}

impl LayoutLength {
    /// Resolves this length against its containing dimension in logical pixels.
    pub fn resolve(self, basis: f32) -> f32 {
        match self {
            Self::Px(px) => px,
            Self::Pct(pct) => pct * basis,
            Self::Calc { pct, px } => pct * basis + px,
        }
    }
}

impl Default for LayoutLength {
    fn default() -> Self {
        Self::Px(0.0)
    }
}

/// An authored length in pixels, physical pixels, parent fractions, or theme spacing steps.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Length {
    Px(f32),
    /// One physical pixel, or one cell in terminal cell mode.
    Hairline,
    /// A fraction of the parent: `Pct(0.5)` is half.
    Pct(f32),
    /// A fraction of the containing dimension plus a signed logical-pixel offset.
    Calc {
        pct: f32,
        px: f32,
    },
    Auto,
    /// Steps of the theme's spacing unit, for example `padding(spacing_steps(4.0))`.
    Spacing(f32),
}

/// One physical pixel, or one cell in terminal cell mode.
pub const fn hairline() -> Length {
    Length::Hairline
}

/// A plain number is a length in logical pixels.
impl From<f32> for Length {
    fn from(n: f32) -> Length {
        Length::Px(n)
    }
}
impl From<f64> for Length {
    fn from(n: f64) -> Length {
        Length::Px(n as f32)
    }
}
impl From<i32> for Length {
    fn from(n: i32) -> Length {
        Length::Px(n as f32)
    }
}

impl Edges<Option<Length>> {
    pub fn all(value: impl Into<Length>) -> Self {
        let value = Some(value.into());
        Self { top: value, right: value, bottom: value, left: value }
    }

    pub fn xy(horizontal: impl Into<Length>, vertical: impl Into<Length>) -> Self {
        let horizontal = Some(horizontal.into());
        let vertical = Some(vertical.into());
        Self { top: vertical, right: horizontal, bottom: vertical, left: horizontal }
    }

    pub fn horizontal(value: impl Into<Length>) -> Self {
        let value = Some(value.into());
        Self { left: value, right: value, ..Self::default() }
    }

    pub fn vertical(value: impl Into<Length>) -> Self {
        let value = Some(value.into());
        Self { top: value, bottom: value, ..Self::default() }
    }

    pub fn top(value: impl Into<Length>) -> Self {
        Self { top: Some(value.into()), ..Self::default() }
    }

    pub fn right(value: impl Into<Length>) -> Self {
        Self { right: Some(value.into()), ..Self::default() }
    }

    pub fn bottom(value: impl Into<Length>) -> Self {
        Self { bottom: Some(value.into()), ..Self::default() }
    }

    pub fn left(value: impl Into<Length>) -> Self {
        Self { left: Some(value.into()), ..Self::default() }
    }
}

macro_rules! uniform_edges {
    ($($ty:ty),+ $(,)?) => {$(
        impl From<$ty> for Edges<Option<Length>> {
            fn from(value: $ty) -> Self {
                Self::all(value)
            }
        }
    )+};
}

uniform_edges!(Length, i32, f32, f64);

impl Length {
    /// A fraction of the containing dimension plus a signed logical-pixel offset.
    pub const fn calc(pct: f32, px: f32) -> Self {
        Self::Calc { pct, px }
    }

    /// Resolves an offset expressed in theme units before adding a relative term.
    pub fn calc_with_theme(pct: f32, offset: impl Into<Self>, theme: &Theme) -> Option<Self> {
        offset.into().resolve_pixels(theme).map(|px| Self::calc(pct, px))
    }

    /// Pixels at 1× scale, or `None` for a fraction or `Auto`.
    pub fn resolve_pixels(self, theme: &Theme) -> Option<f32> {
        self.resolve_pixels_at_scale(theme, 1.0)
    }

    /// Logical pixels at the given viewport scale, or `None` for a fraction or `Auto`.
    pub fn resolve_pixels_at_scale(self, t: &Theme, scale: f32) -> Option<f32> {
        match self {
            Length::Px(n) => Some(n),
            Length::Hairline => {
                let cell_mode = t.terminal_cell_size() == Some(crate::model::geometry::Size::new(1.0, 1.0));
                Some(if cell_mode { 1.0 } else { 1.0 / hairline_scale(scale) })
            }
            Length::Spacing(n) => Some(n * t.spacing_step()),
            Length::Calc { pct: 0.0, px } => Some(px),
            Length::Pct(_) | Length::Calc { .. } | Length::Auto => None,
        }
    }
    pub fn resolved(self, theme: &Theme) -> Option<LayoutLength> {
        self.resolved_at_scale(theme, 1.0)
    }

    /// Resolves theme units and hairlines, preserving containing-size terms.
    pub fn resolved_at_scale(self, theme: &Theme, scale: f32) -> Option<LayoutLength> {
        match self {
            Length::Pct(fraction) => Some(LayoutLength::Pct(fraction)),
            Length::Calc { pct, px } => Some(LayoutLength::Calc { pct, px }),
            value => value.resolve_pixels_at_scale(theme, scale).map(LayoutLength::Px),
        }
    }
}

pub(crate) fn hairline_scale(scale: f32) -> f32 {
    if scale.is_finite() { scale.max(1.0) } else { 1.0 }
}
