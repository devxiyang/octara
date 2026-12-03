//! Named maximum widths and viewport breakpoints.

/// Container widths (Tailwind v4 `max-w-3xs` … `max-w-7xl`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ContainerWidthToken {
    Xs3,
    Xs2,
    Xs,
    Sm,
    Md,
    Lg,
    Xl,
    Xl2,
    Xl3,
    Xl4,
    Xl5,
    Xl6,
    Xl7,
}

/// A window size class (Material 3), smallest first: styles for a class apply from its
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

/// The minimum viewport widths used by Tailwind v4 responsive utilities.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum ResponsiveBreakpoint {
    Sm,
    Md,
    Lg,
    Xl,
    Xl2,
}

impl ResponsiveBreakpoint {
    pub const ALL: [Self; 5] = [Self::Sm, Self::Md, Self::Lg, Self::Xl, Self::Xl2];

    pub const fn min_width(self) -> f32 {
        match self {
            Self::Sm => 640.0,
            Self::Md => 768.0,
            Self::Lg => 1024.0,
            Self::Xl => 1280.0,
            Self::Xl2 => 1536.0,
        }
    }

    pub fn at_width(width: f32) -> Option<Self> {
        Self::ALL.into_iter().rev().find(|breakpoint| width >= breakpoint.min_width())
    }
}
