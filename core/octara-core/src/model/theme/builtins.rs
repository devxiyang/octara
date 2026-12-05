//! Theme constructors for semantic palettes and terminal metrics.

use crate::model::window::WindowColorSpace;

use super::{Color, ColorScheme, ColorToken, Contrast, Palette, RadiusToken, Theme, ThemeSeed};

include!(concat!(env!("OUT_DIR"), "/system_palette.rs"));

const COLOR_OVERRIDES: u32 = (1 << ColorToken::BUILTIN.len()) - 1;
const INCREASED_CONTRAST: u32 = 1 << 31;
const _: () = assert!(COLOR_OVERRIDES & INCREASED_CONTRAST == 0);

pub(super) fn system_palette(scheme: ColorScheme, contrast: Contrast) -> (&'static str, Palette) {
    match (scheme, contrast) {
        (ColorScheme::Light, Contrast::Standard) => ("light", SYSTEM_LIGHT),
        (ColorScheme::Dark, Contrast::Standard) => ("dark", SYSTEM_DARK),
        (ColorScheme::Light, Contrast::Increased) => ("high-contrast", INCREASED_LIGHT),
        (ColorScheme::Dark, Contrast::Increased) => ("high-contrast", INCREASED_DARK),
    }
}

impl Theme {
    /// A fixed system theme for the given appearance.
    pub fn system(scheme: ColorScheme) -> Self {
        Self::system_with_contrast(scheme, Contrast::Standard)
    }

    fn system_with_contrast(scheme: ColorScheme, contrast: Contrast) -> Self {
        let (name, palette) = system_palette(scheme, contrast);
        let mut theme = Self::base(name, scheme, palette);
        match contrast {
            Contrast::Standard => {
                theme.metrics.radii[RadiusToken::Small as usize] = 6.0;
                theme.metrics.radii[RadiusToken::Medium as usize] = 8.0;
            }
            Contrast::Increased => theme.palette_overrides |= INCREASED_CONTRAST,
        }
        theme
    }

    pub(super) fn palette_contrast(&self) -> Contrast {
        if self.palette_overrides & INCREASED_CONTRAST == 0 { Contrast::Standard } else { Contrast::Increased }
    }

    /// Creates a fixed theme from a semantic palette in sRGB.
    pub fn from_seed(seed: ThemeSeed) -> Self {
        Self::from_seed_in(seed, WindowColorSpace::Srgb)
    }

    /// Creates a fixed theme in the window's output gamut.
    ///
    /// Display P3 colors use extended sRGB coordinates in the renderer's working space.
    /// The custom palette is retained when changing the theme's color scheme explicitly.
    pub fn from_seed_in(seed: ThemeSeed, color_space: WindowColorSpace) -> Self {
        let display_p3 = color_space == WindowColorSpace::DisplayP3Extended;
        let preset = ThemeSeed { contrast: seed.contrast, ..ThemeSeed::system(seed.scheme) };
        let mut theme = Self::system_with_contrast(seed.scheme, seed.contrast);
        if display_p3 || seed != preset {
            theme.palette = seed.palette(display_p3);
            theme.palette_overrides |= COLOR_OVERRIDES;
        }
        theme
    }

    /// Theme for one-column by one-row viewport units.
    pub fn terminal(scheme: ColorScheme) -> Self {
        Self::system(scheme).override_with(|theme| {
            use super::{Font, TextScale};
            theme.name = "terminal";
            theme.metrics.spacing = 1.0;
            theme.metrics.line_height = 1.0;
            theme.metrics.min_control_radius = 1.0;
            theme.metrics.radii = [0.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0];
            theme.metrics.breakpoints = [80.0, 105.0, 150.0, 200.0];
            theme.metrics.size_class_width = Some(80.0);
            theme.motion.duration_scale = 0.0;
            for font in
                [Font::Caption, Font::Subheadline, Font::Body, Font::Headline, Font::Title3, Font::Title2, Font::Title1, Font::LargeTitle]
            {
                *theme.typography.metric_mut(font) = TextScale::new(1.0, 1.0);
            }
        })
    }

    /// Terminal theme for shared views authored in logical pixels.
    pub fn terminal_logical_pixels(scheme: ColorScheme) -> Self {
        let (_, palette) = system_palette(scheme, Contrast::Standard);
        let mut theme = Self::base("terminal", scheme, palette);
        theme.metrics.spacing = 8.0;
        theme.metrics.breakpoints = [640.0, 840.0, 1200.0, 1600.0];
        theme.metrics.size_class_width = Some(640.0);
        theme.motion.duration_scale = 0.0;
        theme
    }

    /// Layout extent of one terminal cell, when this is a terminal theme.
    pub fn terminal_cell_size(&self) -> Option<crate::model::geometry::Size> {
        self.metrics.size_class_width.map(|width| {
            if width == 80.0 { crate::model::geometry::Size::new(1.0, 1.0) } else { crate::model::geometry::Size::new(8.0, 16.0) }
        })
    }

    /// A high-contrast preview of the dark system theme.
    pub fn high_contrast() -> Self {
        Self::system_with_contrast(ColorScheme::Dark, Contrast::Increased)
    }
}
