//! Semantic color tokens, color expressions, and fills.

use serde::{Deserialize, Serialize};

use super::Theme;

pub type Color = color::AlphaColor<color::Srgb>;

/// `#rrggbb` as a color.
pub const fn rgb(hex: u32) -> Color {
    Color::from_rgb8((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// An opaque Display P3 color. Components use the Display P3 transfer function.
pub fn p3(r: f32, g: f32, b: f32) -> Color {
    color::AlphaColor::<color::DisplayP3>::new([r, g, b, 1.0]).convert()
}

/// Extended-range operations on authored colors.
pub trait ColorExt {
    /// Scales linear RGB, preserving alpha and values above SDR white.
    fn with_edr_gain(self, gain: f32) -> Self;
}

impl ColorExt for Color {
    fn with_edr_gain(self, gain: f32) -> Self {
        let gain = if gain.is_finite() { gain.max(0.0) } else { 1.0 };
        self.map_in::<color::LinearSrgb>(|r, g, b, a| [r * gain, g * gain, b * gain, a])
    }
}

/// Shown for a [`ColorToken::Custom`] the theme does not define (and reported by the kernel).
pub const MISSING: Color = rgb(0xff00ff);

macro_rules! palette {
    ($($token:ident => $field:ident = $index:literal),+ $(,)?) => {
        /// A named color resolved against the effective theme.
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub enum ColorToken {
            $($token,)+
            Custom(&'static str),
        }

        /// Semantic colors used by the default theme and available for typed overrides.
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct Palette {
            $(pub $field: Color,)+
        }

        impl ColorToken {
            pub const BUILTIN: [ColorToken; [$(stringify!($token)),+].len()] = [$(Self::$token),+];

            pub(crate) const fn builtin_index(self) -> Option<u8> {
                Some(match self {
                    $(Self::$token => $index,)+
                    Self::Custom(_) => return None,
                })
            }
        }

        impl Palette {
            pub(crate) fn token(&self, token: ColorToken) -> Option<Color> {
                Some(match token {
                    $(ColorToken::$token => self.$field,)+
                    ColorToken::Custom(_) => return None,
                })
            }

            pub(crate) fn set(&mut self, token: ColorToken, color: Color) {
                match token {
                    $(ColorToken::$token => self.$field = color,)+
                    ColorToken::Custom(_) => unreachable!("custom tokens are owned by the theme"),
                }
            }
        }
    };
}

palette! {
    Canvas => canvas = 0,
    Surface => surface = 1,
    Elevated => elevated = 2,
    Fill => fill = 3,
    FillHover => fill_hover = 4,
    FillPressed => fill_pressed = 5,
    FillSelected => fill_selected = 6,
    Label => label = 7,
    LabelSecondary => label_secondary = 8,
    LabelTertiary => label_tertiary = 9,
    LabelQuaternary => label_quaternary = 10,
    Border => border = 11,
    Separator => separator = 12,
    Outline => outline = 13,
    Accent => accent = 14,
    AccentHover => accent_hover = 15,
    OnAccent => on_accent = 16,
    Focus => focus = 17,
    Selection => selection = 18,
    Info => info = 19,
    Success => success = 20,
    Warning => warning = 21,
    Danger => danger = 22,
    AccentPressed => accent_pressed = 23,
    AccentSubtle => accent_subtle = 24,
    AccentBorder => accent_border = 25,
}

impl ColorToken {
    pub const fn custom(name: &'static str) -> ColorToken {
        ColorToken::Custom(name)
    }

    /// Sets the alpha of this token when resolved.
    pub const fn alpha(self, alpha: f32) -> ColorValue {
        ColorValue::Alpha { base: self, alpha }
    }

    /// Mixes in `other` at the given weight (0–1) when both tokens are resolved.
    pub const fn mix(self, other: ColorToken, weight: f32) -> ColorValue {
        ColorValue::Mix { a: self, b: other, weight }
    }
}

/// The appearance of a theme, used by light and dark style conditions.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize)]
pub enum ColorScheme {
    #[default]
    Light,
    Dark,
}

/// A color as written in a style, optionally resolved from theme tokens.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ColorValue {
    Token(ColorToken),
    Color(Color),
    Alpha { base: ColorToken, alpha: f32 },
    Mix { a: ColorToken, b: ColorToken, weight: f32 },
    MixAlpha { a: ColorToken, b: ColorToken, weight: f32, alpha: f32 },
}

impl From<ColorToken> for ColorValue {
    fn from(t: ColorToken) -> ColorValue {
        ColorValue::Token(t)
    }
}
impl From<Color> for ColorValue {
    fn from(c: Color) -> ColorValue {
        ColorValue::Color(c)
    }
}

/// A color stop of a gradient (GPUI's `LinearColorStop`): a color at a fraction (0–1) of the
/// gradient line.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ColorStop {
    pub color: ColorValue,
    pub percentage: f32,
}

/// `color` at `percentage` (0–1) of the gradient line (GPUI's `linear_color_stop`).
pub fn linear_color_stop(color: impl Into<ColorValue>, percentage: f32) -> ColorStop {
    ColorStop { color: color.into(), percentage }
}

/// The space used to interpolate a gradient between adjacent color stops.
#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum GradientSpace {
    Linear = 0,
    #[default]
    Oklab = 1,
    /// Polar Oklab with the shortest hue arc between stops.
    Oklch = 2,
}

/// A linear gradient between two stops. `angle` is in degrees as in CSS: 0 runs up, 90 to the
/// right, 180 down.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct LinearGradient {
    pub angle: f32,
    pub from: ColorStop,
    pub to: ColorStop,
    pub space: GradientSpace,
}

/// A linear gradient (GPUI's `linear_gradient`): `.background(linear_gradient(90.0,
/// linear_color_stop(ColorToken::Accent, 0.0), linear_color_stop(ColorToken::Surface, 1.0)))`.
pub fn linear_gradient(angle: f32, from: ColorStop, to: ColorStop) -> Fill {
    Fill::Linear(LinearGradient { angle, from, to, space: GradientSpace::default() })
}

/// What fills a box: a color or a gradient.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Fill {
    Solid(ColorValue),
    Linear(LinearGradient),
}

impl Fill {
    pub const fn in_space(self, space: GradientSpace) -> Self {
        match self {
            Self::Linear(gradient) => Self::Linear(LinearGradient { space, ..gradient }),
            Self::Solid(_) => self,
        }
    }
}

impl<P: Into<ColorValue>> From<P> for Fill {
    fn from(p: P) -> Fill {
        Fill::Solid(p.into())
    }
}

impl ColorValue {
    /// Replaces the alpha of a color, including colors resolved lazily from a theme.
    pub const fn with_alpha(self, alpha: f32) -> ColorValue {
        match self {
            Self::Color(color) => Self::Color(color.with_alpha(unit(alpha))),
            Self::Token(base) | Self::Alpha { base, .. } => Self::Alpha { base, alpha },
            Self::Mix { a, b, weight } | Self::MixAlpha { a, b, weight, .. } => Self::MixAlpha { a, b, weight, alpha },
        }
    }

    /// The color, and the custom token name if the theme lacks it.
    pub fn resolve(self, theme: &Theme) -> (Color, Option<&'static str>) {
        let token = |token| {
            theme.try_get(token).ok_or_else(|| match token {
                ColorToken::Custom(name) => name,
                _ => unreachable!("built-in tokens have default colors"),
            })
        };
        let mixed = |a, b, weight| Ok(token(a)?.lerp_rect(token(b)?, unit(weight)));
        let color = match self {
            Self::Color(color) => Ok(color),
            Self::Token(base) => token(base),
            Self::Alpha { base, alpha } => token(base).map(|color| color.with_alpha(unit(alpha))),
            Self::Mix { a, b, weight } => mixed(a, b, weight),
            Self::MixAlpha { a, b, weight, alpha } => mixed(a, b, weight).map(|color| color.with_alpha(unit(alpha))),
        };
        match color {
            Ok(color) => (color, None),
            Err(name) => (MISSING, Some(name)),
        }
    }
}

const fn unit(value: f32) -> f32 {
    if value.is_nan() { 0.0 } else { value.clamp(0.0, 1.0) }
}

/// WCAG relative luminance of an sRGB color.
pub(super) fn luminance(c: Color) -> f32 {
    let lin = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    let [r, g, b, _] = c.components;
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

/// `fg` (with its alpha) over the opaque `bg`.
pub fn over(fg: Color, bg: Color) -> Color {
    let a = fg.components[3];
    let mix = |i: usize| fg.components[i] * a + bg.components[i] * (1.0 - a);
    Color::new([mix(0), mix(1), mix(2), 1.0])
}

/// The WCAG contrast ratio of two opaque colors (1 to 21).
pub fn contrast(a: Color, b: Color) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// A resolved gradient with two colors at fractional positions on its gradient line.
/// The angle is in degrees. Zero points up and 90 points right. Colors interpolate in premultiplied form.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Gradient {
    pub angle: f32,
    pub from: (Color, f32),
    pub to: (Color, f32),
    pub space: GradientSpace,
}
