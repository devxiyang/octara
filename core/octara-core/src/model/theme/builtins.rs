//! Semantic system palettes for light and dark appearance.

use super::{Color, ColorScheme, Palette, RadiusToken, Theme, rgb};

impl Theme {
    pub fn system(scheme: ColorScheme) -> Self {
        let mut theme = Self::base_system(scheme);
        theme.metrics.radii[RadiusToken::Medium as usize] = 8.0;
        let dark = scheme == ColorScheme::Dark;
        let neutral = if dark { Color::WHITE } else { Color::BLACK };
        let palette = &mut theme.palette;
        palette.fill = neutral.with_alpha(if dark { 0.07 } else { 0.045 });
        palette.fill_hover = neutral.with_alpha(if dark { 0.11 } else { 0.075 });
        palette.fill_pressed = neutral.with_alpha(if dark { 0.15 } else { 0.11 });
        palette.fill_selected = palette.fill_pressed;
        palette.border = neutral.with_alpha(0.10);
        palette.separator = neutral.with_alpha(0.07);
        palette.outline = neutral.with_alpha(0.28);
        palette.label = neutral.with_alpha(if dark { 0.92 } else { 0.88 });
        palette.label_secondary = neutral.with_alpha(if dark { 0.58 } else { 0.55 });
        theme
    }

    fn base_system(scheme: ColorScheme) -> Self {
        let dark = scheme == ColorScheme::Dark;
        let neutral = if dark { Color::WHITE } else { Color::BLACK };
        let accent = rgb(if dark { 0x0a84ff } else { 0x007aff });
        let palette = Palette {
            canvas: rgb(if dark { 0x1c1c1e } else { 0xffffff }),
            surface: rgb(if dark { 0x242426 } else { 0xf5f5f7 }),
            elevated: rgb(if dark { 0x2c2c2e } else { 0xffffff }),
            fill: neutral.with_alpha(if dark { 0.07 } else { 0.05 }),
            fill_hover: neutral.with_alpha(if dark { 0.11 } else { 0.08 }),
            fill_pressed: neutral.with_alpha(if dark { 0.16 } else { 0.12 }),
            fill_selected: neutral.with_alpha(if dark { 0.16 } else { 0.12 }),
            label: neutral.with_alpha(if dark { 0.90 } else { 0.85 }),
            label_secondary: neutral.with_alpha(0.55),
            label_tertiary: neutral.with_alpha(if dark { 0.30 } else { 0.28 }),
            label_quaternary: neutral.with_alpha(if dark { 0.16 } else { 0.14 }),
            border: neutral.with_alpha(0.18),
            separator: neutral.with_alpha(if dark { 0.10 } else { 0.08 }),
            outline: neutral.with_alpha(0.36),
            accent,
            accent_hover: rgb(if dark { 0x409cff } else { 0x006ee6 }),
            on_accent: Color::WHITE,
            focus: accent,
            selection: accent.with_alpha(if dark { 0.32 } else { 0.24 }),
            info: accent,
            success: rgb(if dark { 0x30d158 } else { 0x34c759 }),
            warning: rgb(if dark { 0xff9f0a } else { 0xff9500 }),
            danger: rgb(if dark { 0xff453a } else { 0xff3b30 }),
            accent_pressed: rgb(if dark { 0x006dd9 } else { 0x005fc4 }),
            accent_subtle: accent.with_alpha(0.12),
            accent_border: accent.with_alpha(0.46),
        };
        Self::base(if dark { "dark" } else { "light" }, scheme, palette)
    }

    /// Theme for one-column by one-row viewport units.
    pub fn terminal(scheme: ColorScheme) -> Self {
        Self::base_system(scheme).override_with(|theme| {
            use super::{Font, TextScale};
            theme.name = "terminal";
            theme.metrics.spacing = 1.0;
            theme.metrics.line_height = 1.0;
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
        let mut theme = Self::base_system(scheme);
        theme.name = "terminal";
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
        Self::base_system(ColorScheme::Dark).override_with(|theme| {
            theme.name = "high-contrast";
            theme.palette.canvas = Color::BLACK;
            theme.palette.label = Color::WHITE;
            theme.palette.label_secondary = Color::WHITE.with_alpha(0.88);
            theme.palette.separator = Color::WHITE.with_alpha(0.44);
            theme.palette.outline = Color::WHITE;
        })
    }
}
