//! Authored and resolved lengths with optional containing-size terms.

use crate::model::theme::{ContainerWidthToken, Theme};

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

/// A length as written: pixels, a fraction of the parent, automatic, or theme steps.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Length {
    Px(f32),
    /// A fraction of the parent: `Pct(0.5)` is half.
    Pct(f32),
    /// A fraction of the containing dimension plus a signed logical-pixel offset.
    Calc {
        pct: f32,
        px: f32,
    },
    Auto,
    /// Steps of the theme's spacing unit, for example `p(sp(4.0))`.
    Spacing(f32),
    /// A container width from the theme, for example `max_w(ContainerWidthToken::Md)`.
    Container(ContainerWidthToken),
    /// Multiples of the theme's `rem` (16 px by default).
    Rems(f32),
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

impl From<ContainerWidthToken> for Length {
    fn from(step: ContainerWidthToken) -> Self {
        Self::Container(step)
    }
}

impl Length {
    /// A fraction of the containing dimension plus a signed logical-pixel offset.
    pub const fn calc(pct: f32, px: f32) -> Self {
        Self::Calc { pct, px }
    }

    /// Resolves an offset expressed in theme units before adding a relative term.
    pub fn calc_with_theme(pct: f32, offset: impl Into<Self>, theme: &Theme) -> Option<Self> {
        offset.into().px(theme).map(|px| Self::calc(pct, px))
    }

    /// Pixels, or `None` for a fraction or `Auto`.
    pub fn px(self, t: &Theme) -> Option<f32> {
        match self {
            Length::Px(n) => Some(n),
            Length::Spacing(n) => Some(n * t.spacing_step()),
            Length::Container(c) => Some(t.container_of(c)),
            Length::Rems(n) => Some(n * t.rem),
            Length::Calc { pct: 0.0, px } => Some(px),
            Length::Pct(_) | Length::Calc { .. } | Length::Auto => None,
        }
    }
    pub fn resolved(self, theme: &Theme) -> Option<LayoutLength> {
        match self {
            Length::Pct(fraction) => Some(LayoutLength::Pct(fraction)),
            Length::Calc { pct, px } => Some(LayoutLength::Calc { pct, px }),
            value => value.px(theme).map(LayoutLength::Px),
        }
    }
}
