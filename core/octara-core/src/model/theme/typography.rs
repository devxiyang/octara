//! Theme typography tokens and paired metrics.

/// Semantic font roles shared by themes and authored views.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Font {
    Caption,
    Subheadline,
    Body,
    Headline,
    Title3,
    Title2,
    Title1,
    LargeTitle,
}

impl Font {
    pub const fn default_weight(self) -> Weight {
        match self {
            Self::Caption | Self::Body => Weight::Regular,
            Self::Subheadline if cfg!(target_os = "ios") => Weight::Medium,
            Self::Subheadline => Weight::Regular,
            Self::Headline | Self::Title3 | Self::Title2 => Weight::Semibold,
            Self::Title1 | Self::LargeTitle => Weight::Bold,
        }
    }
}

/// Semantic font metrics. Override an individual role without redefining the other roles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Typography {
    pub sans: &'static str,
    pub mono: &'static str,
    pub caption: TextScale,
    pub subheadline: TextScale,
    pub body: TextScale,
    pub headline: TextScale,
    pub title3: TextScale,
    pub title2: TextScale,
    pub title1: TextScale,
    pub large_title: TextScale,
}

impl Typography {
    pub(crate) fn metric(&self, font: Font) -> &TextScale {
        match font {
            Font::Caption => &self.caption,
            Font::Subheadline => &self.subheadline,
            Font::Body => &self.body,
            Font::Headline => &self.headline,
            Font::Title3 => &self.title3,
            Font::Title2 => &self.title2,
            Font::Title1 => &self.title1,
            Font::LargeTitle => &self.large_title,
        }
    }

    pub(crate) fn metric_mut(&mut self, font: Font) -> &mut TextScale {
        match font {
            Font::Caption => &mut self.caption,
            Font::Subheadline => &mut self.subheadline,
            Font::Body => &mut self.body,
            Font::Headline => &mut self.headline,
            Font::Title3 => &mut self.title3,
            Font::Title2 => &mut self.title2,
            Font::Title1 => &mut self.title1,
            Font::LargeTitle => &mut self.large_title,
        }
    }
}

impl Default for Typography {
    fn default() -> Self {
        let metrics = |desktop: (f32, f32), touch: (f32, f32)| {
            let (size, line_height) = if cfg!(target_os = "ios") { touch } else { desktop };
            TextScale::new(size, line_height)
        };
        Self {
            sans: "system-ui",
            mono: "ui-monospace",
            caption: metrics((11.0, 14.0), (12.0, 16.0)),
            subheadline: metrics((12.0, 16.0), (15.0, 20.0)),
            body: metrics((13.0, 18.0), (17.0, 22.0)),
            headline: metrics((13.0, 18.0), (17.0, 22.0)),
            title3: metrics((15.0, 20.0), (20.0, 25.0)),
            title2: metrics((17.0, 22.0), (22.0, 28.0)),
            title1: metrics((22.0, 28.0), (28.0, 34.0)).with_tracking(-0.015),
            large_title: metrics((26.0, 32.0), (34.0, 41.0)).with_tracking(-0.02),
        }
    }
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

/// An OpenType font weight, including intermediate variable-font weights.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Weight(u16);

#[allow(non_upper_case_globals)]
impl Weight {
    pub const Thin: Self = Self(100);
    pub const Light: Self = Self(300);
    pub const Regular: Self = Self(400);
    pub const Medium: Self = Self(500);
    pub const Semibold: Self = Self(600);
    pub const Bold: Self = Self(700);
    pub const Heavy: Self = Self(900);

    pub const fn value(self) -> u16 {
        self.0
    }
}

impl From<u16> for Weight {
    fn from(value: u16) -> Self {
        Self(value.clamp(1, 1000))
    }
}

impl From<i32> for Weight {
    fn from(value: i32) -> Self {
        Self(value.clamp(1, 1000) as u16)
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
