//! Immutable token overlays shared by the engine and external component packs.

use super::{ColorScheme, Material, MaterialStyle, Theme};

/// Supplies a complete theme for the requested scheme. Resolve the pack at
/// theme construction time and publish the result through the ordinary theme binding.
pub trait ThemePack {
    fn theme(&self, scheme: ColorScheme) -> Theme;
}

/// Typed overrides for material treatment.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Materials([Option<MaterialStyle>; 7]);

impl Materials {
    pub fn set(&mut self, material: Material, style: MaterialStyle) {
        self.0[material as usize] = Some(style);
    }

    pub fn get(&self, material: Material) -> Option<MaterialStyle> {
        self.0[material as usize]
    }
}

/// Motion settings shared by the controls in a theme scope.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionDefaults {
    pub duration_scale: f32,
    pub press_scale: f32,
}

impl Default for MotionDefaults {
    fn default() -> Self {
        Self { duration_scale: 1.0, press_scale: 0.985 }
    }
}
