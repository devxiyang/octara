use crate::{ColorTier, CursorShape, UnitScale, WidthPolicy};
use octara::tui::{IconProfile, ScreenMode};
use octara_core::model::geometry::{Size, WindowViewport};
use octara_core::model::theme::{Color, ColorScheme, Theme};

#[derive(Clone, Copy, Debug)]
pub struct TuiOptions {
    #[cfg(feature = "inspect")]
    pub inspect_socket: Option<&'static str>,
    #[cfg(feature = "inspect")]
    pub inspect_from_env: bool,
    /// Allow authenticated peers on the inspection socket to submit semantic actions.
    #[cfg(feature = "inspect")]
    pub inspect_actions: bool,
    pub screen: ScreenMode,
    pub target_fps: u8,
    pub copy_on_select: Option<bool>,
    pub scroll_speed: f32,
    pub reduce_motion: bool,
    pub icons: IconProfile,
    pub mouse: Option<bool>,
    pub units: UnitScale,
    pub cursor: CursorShape,
    pub tint_cursor: bool,
    pub color_scheme: Option<ColorScheme>,
}

impl Default for TuiOptions {
    fn default() -> Self {
        Self {
            #[cfg(feature = "inspect")]
            inspect_socket: None,
            #[cfg(feature = "inspect")]
            inspect_from_env: true,
            #[cfg(feature = "inspect")]
            inspect_actions: false,
            screen: ScreenMode::AlternateScreen,
            target_fps: 60,
            copy_on_select: None,
            scroll_speed: 1.0,
            reduce_motion: false,
            icons: IconProfile::Unicode,
            mouse: None,
            units: UnitScale::Cell,
            cursor: CursorShape::Bar,
            tint_cursor: false,
            color_scheme: None,
        }
    }
}

impl TuiOptions {
    pub(crate) fn frame_interval(self) -> std::time::Duration {
        std::time::Duration::from_nanos(1_000_000_000 / u64::from(self.target_fps.clamp(1, 120)))
    }

    pub(crate) fn alternate(self) -> bool {
        self.screen == ScreenMode::AlternateScreen
    }

    pub(crate) fn split_footer(self) -> bool {
        matches!(self.screen, ScreenMode::SplitFooter { .. })
    }

    pub(crate) fn mouse(self) -> bool {
        self.mouse.unwrap_or(self.alternate())
    }

    pub(crate) fn theme(self, capabilities: Capabilities) -> Theme {
        let scheme = self.color_scheme.unwrap_or_else(|| capabilities.scheme());
        match self.units {
            UnitScale::Cell => Theme::terminal(scheme),
            UnitScale::LogicalPx => Theme::terminal_logical_pixels(scheme),
        }
    }

    pub fn window(self, cols: u16, rows: u16) -> WindowViewport {
        WindowViewport {
            size: Size::new(f32::from(cols.max(1)) * self.units.x(), f32::from(rows.max(1)) * self.units.y()),
            ..WindowViewport::default()
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Capabilities {
    pub synchronized: bool,
    pub grapheme_clusters: bool,
    pub kitty_keyboard: bool,
    pub background: Option<Color>,
    pub foreground: Option<Color>,
    pub reported_scheme: Option<ColorScheme>,
    pub styled_underlines: bool,
    pub pointer_shapes: bool,
    pub color: ColorTier,
    pub repeat: bool,
    #[cfg(feature = "inline-images")]
    pub kitty_graphics: bool,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            synchronized: false,
            grapheme_clusters: false,
            kitty_keyboard: false,
            background: None,
            foreground: None,
            reported_scheme: None,
            styled_underlines: false,
            pointer_shapes: false,
            color: ColorTier::Ansi256,
            repeat: false,
            #[cfg(feature = "inline-images")]
            kitty_graphics: false,
        }
    }
}

impl Capabilities {
    pub fn scheme(self) -> ColorScheme {
        if let Some(scheme) = self.reported_scheme {
            return scheme;
        }
        if let Some(color) = self.background {
            let [r, g, b, _] = color.components;
            if 0.2126 * r + 0.7152 * g + 0.0722 * b > 0.55 {
                return ColorScheme::Light;
            }
        }
        ColorScheme::Dark
    }

    pub(crate) fn palette(self) -> octara::tui::TuiPalette {
        octara::tui::TuiPalette { foreground: self.foreground, background: self.background, scheme: self.reported_scheme }
    }

    pub(crate) fn width(self) -> WidthPolicy {
        if self.grapheme_clusters { WidthPolicy::Mode2027 } else { WidthPolicy::Standard }
    }
}
