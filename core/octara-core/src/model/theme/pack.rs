//! Immutable token overlays shared by the engine and external component packs.

use super::{ColorScheme, MaterialStyle, MaterialToken, MotionToken, Theme};
use crate::model::motion::Motion;

/// Supplies a complete theme for the requested scheme. Resolve the pack at
/// theme construction time and publish the result through the ordinary theme binding.
pub trait ThemePack {
    fn theme(&self, scheme: ColorScheme) -> Theme;
}

/// Optional material and motion overrides. Unspecified tokens inherit defaults.
/// An overlay is installed by static reference and indexed directly during resolution.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ThemeTokenOverlay {
    materials: [Option<MaterialStyle>; 7],
    motion: [Option<Motion>; 5],
}

impl ThemeTokenOverlay {
    pub const fn new() -> Self {
        Self { materials: [None; 7], motion: [None; 5] }
    }

    pub const fn with_material(mut self, token: MaterialToken, style: MaterialStyle) -> Self {
        self.materials[token as usize] = Some(style);
        self
    }

    pub const fn with_motion(mut self, token: MotionToken, motion: Motion) -> Self {
        self.motion[token as usize] = Some(motion);
        self
    }

    pub(super) fn material(&self, token: MaterialToken) -> Option<MaterialStyle> {
        self.materials[token as usize]
    }

    pub(super) fn motion(&self, token: MotionToken) -> Option<Motion> {
        self.motion[token as usize]
    }
}
