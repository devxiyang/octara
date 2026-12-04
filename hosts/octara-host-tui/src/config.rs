use crate::{ColorTier, CursorShape, UnitScale, WidthPolicy};
use octara_core::model::geometry::{Size, WindowViewport};
use octara_core::model::theme::{Color, ColorScheme, Theme};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InlineExitPolicy {
    #[default]
    ClearLive,
    PreserveLive,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TuiViewport {
    #[default]
    InlineScrollback,
    AltScreen,
}

#[derive(Clone, Copy, Debug)]
pub struct TuiOptions {
    pub viewport: TuiViewport,
    pub max_live_rows: u16,
    pub exit_policy: InlineExitPolicy,
    pub mouse: Option<bool>,
    pub units: UnitScale,
    pub cursor: CursorShape,
    pub color_scheme: Option<ColorScheme>,
}

impl Default for TuiOptions {
    fn default() -> Self {
        Self {
            viewport: TuiViewport::InlineScrollback,
            max_live_rows: 24,
            exit_policy: InlineExitPolicy::ClearLive,
            mouse: None,
            units: UnitScale::Cell,
            cursor: CursorShape::Bar,
            color_scheme: None,
        }
    }
}

impl TuiOptions {
    pub(crate) fn mouse(self) -> bool {
        self.mouse.unwrap_or(self.viewport == TuiViewport::AltScreen)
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
            color: ColorTier::Ansi256,
            repeat: false,
            #[cfg(feature = "inline-images")]
            kitty_graphics: false,
        }
    }
}

impl Capabilities {
    pub fn scheme(self) -> ColorScheme {
        if let Some(color) = self.background {
            let [r, g, b, _] = color.components;
            if 0.2126 * r + 0.7152 * g + 0.0722 * b > 0.55 {
                return ColorScheme::Light;
            }
        }
        ColorScheme::Dark
    }

    pub(crate) fn width(self) -> WidthPolicy {
        if self.grapheme_clusters { WidthPolicy::Mode2027 } else { WidthPolicy::Standard }
    }
}
