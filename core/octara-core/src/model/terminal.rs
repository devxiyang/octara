//! Cell-native metadata shared by terminal hosts and authoring libraries.

use crate::model::theme::{Color, ColorScheme, ColorValue};
use std::{collections::BTreeMap, sync::Arc};

/// The state reported by a program through OSC 7501.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProgramStatus {
    #[default]
    Idle,
    Working,
    Done,
    Blocked(BlockedReason),
    Error,
}

/// The input a blocked program is waiting for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockedReason {
    Permission,
    Question,
    Auth,
    /// The producer left out the reason or reported an unrecognized kind.
    Unspecified,
}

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

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TuiPalette {
    pub foreground: Option<Color>,
    pub background: Option<Color>,
    /// Authoritative scheme when the terminal supports color-scheme reports.
    pub scheme: Option<ColorScheme>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TuiCaret {
    #[default]
    Bar,
    Block,
    Hidden,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TuiPointer {
    #[default]
    Default,
    Text,
    HorizontalResize,
    VerticalResize,
    Link,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnderlineStyle {
    Straight,
    Curly,
    Dotted,
    Dashed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellUnderline {
    pub style: UnderlineStyle,
    pub color: Option<ColorValue>,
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

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct FrameStyle: u8 {
        const BOLD = 1;
        const DIM = 2;
        const ITALIC = 4;
        const UNDERLINE = 8;
        const INVERSE = 16;
    }
}

/// Geometry and SGR attributes of a cell supplied by a terminal surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameDecoration {
    /// The full grapheme when the leading scalar is insufficient.
    pub grapheme: Option<Arc<str>>,
    pub columns: u8,
    pub style: FrameStyle,
}

/// A row-major cell canvas. Cells left empty are transparent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrameBuffer {
    columns: u16,
    rows: u16,
    cells: Vec<Option<FrameCell>>,
    decorations: BTreeMap<usize, FrameDecoration>,
}

impl FrameBuffer {
    pub fn new(columns: u16, rows: u16) -> Self {
        Self { columns, rows, cells: vec![None; usize::from(columns) * usize::from(rows)], decorations: BTreeMap::new() }
    }

    pub fn size(&self) -> (u16, u16) {
        (self.columns, self.rows)
    }

    pub fn set(&mut self, x: u16, y: u16, cell: FrameCell) {
        if x < self.columns && y < self.rows {
            let index = usize::from(y) * usize::from(self.columns) + usize::from(x);
            self.cells[index] = Some(cell);
            self.decorations.remove(&index);
        }
    }

    pub fn set_decorated(&mut self, x: u16, y: u16, cell: FrameCell, decoration: FrameDecoration) {
        if x < self.columns && y < self.rows {
            self.set(x, y, cell);
            self.decorations.insert(usize::from(y) * usize::from(self.columns) + usize::from(x), decoration);
        }
    }

    pub fn decoration(&self, x: u16, y: u16) -> Option<&FrameDecoration> {
        if x >= self.columns || y >= self.rows {
            return None;
        }
        self.decorations.get(&(usize::from(y) * usize::from(self.columns) + usize::from(x)))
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
    pub caret: Option<TuiCaret>,
    pub shadow: bool,
    pub underline: Option<CellUnderline>,
}

#[doc(hidden)]
pub fn mix_oklab(from: Color, to: Color, amount: f32) -> Color {
    from.with_alpha(1.0).convert::<color::Oklab>().lerp_rect(to.with_alpha(1.0).convert(), amount).convert()
}
