//! Theme typography tokens and paired metrics.

/// Paired text size and line height steps (Tailwind `text-xs` … `text-9xl`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FontSizeToken {
    Xs,
    Sm,
    Base,
    Lg,
    Xl,
    Xl2,
    Xl3,
    Xl4,
    Xl5,
    Xl6,
    Xl7,
    Xl8,
    Xl9,
}

/// Font size, default line height, and optical tracking at a typography step.
#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub struct TextScale {
    /// Font size in logical pixels.
    pub size: f32,
    /// Height of a line in logical pixels.
    pub line_height: f32,
    /// Extra space between letters in em, as a fraction of the font size.
    #[serde(default)]
    pub tracking: f32,
}

impl TextScale {
    pub const fn new(size: f32, line_height: f32) -> Self {
        Self { size, line_height, tracking: 0.0 }
    }

    pub const fn with_tracking(mut self, em: f32) -> Self {
        self.tracking = em;
        self
    }

    pub const fn tracking_pixels(self) -> f32 {
        self.size * self.tracking
    }
}

/// Named Tailwind font weights.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u16)]
pub enum FontWeightToken {
    Thin = 100,
    ExtraLight = 200,
    Light = 300,
    Normal = 400,
    Medium = 500,
    Semibold = 600,
    Bold = 700,
    ExtraBold = 800,
    Black = 900,
}

impl FontWeightToken {
    pub const fn value(self) -> u16 {
        self as u16
    }
}

impl From<FontWeightToken> for u16 {
    fn from(token: FontWeightToken) -> Self {
        token.value()
    }
}

/// Named Tailwind line height multipliers.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum LeadingToken {
    None,
    Tight,
    Snug,
    Normal,
    Relaxed,
    Loose,
}

impl LeadingToken {
    pub const fn ratio(self) -> f32 {
        match self {
            Self::None => 1.0,
            Self::Tight => 1.25,
            Self::Snug => 1.375,
            Self::Normal => 1.5,
            Self::Relaxed => 1.625,
            Self::Loose => 2.0,
        }
    }
}

/// A font family as written in a style.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Family {
    /// The theme's sans-serif family (the default).
    #[default]
    Sans,
    /// The theme's monospace family.
    Mono,
    /// A registered family by name.
    Named(&'static str),
}
