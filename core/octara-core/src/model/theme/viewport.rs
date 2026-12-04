//! Window size classes and viewport breakpoints.

/// A window size class, smallest first: styles for a class apply from its
/// minimum width up. Widths come from the theme (dp / logical pixels).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub enum Breakpoint {
    /// Below 600: phones in portrait.
    #[default]
    Compact,
    /// From 600: tablets in portrait, foldables, small windows.
    Medium,
    /// From 840: tablets in landscape, desktop windows.
    Expanded,
    /// From 1200: large desktop windows.
    Large,
    /// From 1600: very wide windows.
    ExtraLarge,
}

impl Breakpoint {
    pub const ALL: [Breakpoint; 5] =
        [Breakpoint::Compact, Breakpoint::Medium, Breakpoint::Expanded, Breakpoint::Large, Breakpoint::ExtraLarge];
}

/// Named viewport width thresholds.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum ResponsiveBreakpoint {
    Small,
    Medium,
    Large,
    ExtraLarge,
    DoubleExtraLarge,
}

impl ResponsiveBreakpoint {
    pub const ALL: [Self; 5] = [Self::Small, Self::Medium, Self::Large, Self::ExtraLarge, Self::DoubleExtraLarge];

    pub const fn min_width(self) -> f32 {
        match self {
            Self::Small => 640.0,
            Self::Medium => 768.0,
            Self::Large => 1024.0,
            Self::ExtraLarge => 1280.0,
            Self::DoubleExtraLarge => 1536.0,
        }
    }

    pub fn at_width(width: f32) -> Option<Self> {
        Self::ALL.into_iter().rev().find(|breakpoint| width >= breakpoint.min_width())
    }
}
