//! Cell-native metadata shared by terminal hosts and authoring libraries.

use crate::model::theme::Color;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnitScale {
    #[default]
    Cell,
    LogicalPx,
}

impl UnitScale {
    pub const fn x(self) -> f32 {
        match self {
            Self::Cell => 1.0,
            Self::LogicalPx => 8.0,
        }
    }

    pub const fn y(self) -> f32 {
        match self {
            Self::Cell => 1.0,
            Self::LogicalPx => 16.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InlineExitPolicy {
    #[default]
    ClearLive,
    PreserveLive,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScreenMode {
    #[default]
    AlternateScreen,
    SplitFooter {
        max_live_rows: u16,
        exit: InlineExitPolicy,
    },
    MainScreen {
        height: u16,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColorTier {
    #[default]
    TrueColor,
    Ansi256,
    Ansi16,
    NoColor,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IconProfile {
    #[default]
    Unicode,
    NerdFont,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TuiCapabilities {
    pub color: ColorTier,
    pub screen: ScreenMode,
    pub columns: u16,
    pub rows: u16,
    pub icons: IconProfile,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BorderStyle {
    #[default]
    None,
    Single,
    Rounded,
    Heavy,
    Double,
    LeftBar,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TitleAlignment {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BorderTitle {
    pub text: Arc<str>,
    pub alignment: TitleAlignment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellEffectHint {
    FadeOverlay,
    StatusPulse,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameCell {
    pub glyph: char,
    pub foreground: Color,
    pub background: Color,
}

impl FrameCell {
    pub fn half_blocks(upper: Color, lower: Color) -> Self {
        Self { glyph: '▀', foreground: upper, background: lower }
    }
}

/// A row-major cell canvas. Cells left empty are transparent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrameBuffer {
    columns: u16,
    rows: u16,
    cells: Vec<Option<FrameCell>>,
}

impl FrameBuffer {
    pub fn new(columns: u16, rows: u16) -> Self {
        Self { columns, rows, cells: vec![None; usize::from(columns) * usize::from(rows)] }
    }

    pub fn size(&self) -> (u16, u16) {
        (self.columns, self.rows)
    }

    pub fn set(&mut self, x: u16, y: u16, cell: FrameCell) {
        if x < self.columns && y < self.rows {
            self.cells[usize::from(y) * usize::from(self.columns) + usize::from(x)] = Some(cell);
        }
    }

    pub fn get(&self, x: u16, y: u16) -> Option<FrameCell> {
        if x >= self.columns || y >= self.rows {
            return None;
        }
        self.cells[usize::from(y) * usize::from(self.columns) + usize::from(x)]
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CellMetadata {
    pub border: Option<BorderStyle>,
    pub title: Option<BorderTitle>,
    pub effect: Option<CellEffectHint>,
    pub frame: Option<Arc<FrameBuffer>>,
}

#[doc(hidden)]
pub fn mix_oklab(from: Color, to: Color, amount: f32) -> Color {
    from.with_alpha(1.0).convert::<color::Oklab>().lerp_rect(to.with_alpha(1.0).convert(), amount).convert()
}
