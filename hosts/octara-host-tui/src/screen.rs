use crate::ansi::{Ansi, CursorShape, FrameWriter};
use crate::cell::Grid;
use crate::history::HistoryRows;
use crate::{Capabilities, InlineExitPolicy, ScreenMode, TuiOptions};
use std::{io, io::Write};

pub(crate) struct Frame<'a> {
    pub terminal: (usize, usize),
    pub history: HistoryRows<'a>,
    pub caret: Option<(usize, usize, CursorShape)>,
    pub tint: Option<[u8; 3]>,
    pub options: TuiOptions,
    pub capabilities: Capabilities,
}

#[derive(Default)]
pub(crate) struct Screen {
    pub grid: Grid,
    pub cursor_row: usize,
    terminal: (usize, usize),
    pub anchor: Option<usize>,
    pub resize_cursor: Option<usize>,
    caret: Option<(usize, usize, CursorShape)>,
    tint: Option<[u8; 3]>,
    ansi: Ansi,
    #[cfg(feature = "inline-images")]
    pub graphics: crate::graphics::Graphics,
}

impl Screen {
    pub(crate) fn main_anchor(&self, rows: usize, height: u16) -> usize {
        self.resize_cursor
            .map(|cursor| cursor.saturating_sub(self.cursor_row))
            .or(self.anchor)
            .unwrap_or_else(|| rows.saturating_sub(usize::from(height.max(1))))
            .min(rows - 1)
    }

    pub(crate) fn present(&mut self, grid: &mut Grid, frame: Frame<'_>, writer: &mut dyn FrameWriter) -> io::Result<bool> {
        let Frame { terminal, history, caret, tint, options, capabilities } = frame;
        let (cols, rows) = terminal;
        let resized = self.terminal != terminal;
        let inline = options.split_footer();
        let previous = self.grid.rows;
        let reset = resized || history.rows != 0;
        #[cfg(feature = "inline-images")]
        let graphics_changed = capabilities.kitty_graphics && (self.graphics.changed() || reset);
        #[cfg(not(feature = "inline-images"))]
        let graphics_changed = false;
        if !reset
            && !graphics_changed
            && history.bytes.is_empty()
            && self.caret == caret
            && self.tint == tint
            && self.grid.row_versions == grid.row_versions
        {
            return Ok(false);
        }
        let ansi = &mut self.ansi;
        ansi.begin(capabilities.color, capabilities.repeat);
        ansi.set_styled_underlines(capabilities.styled_underlines);
        let recovering = inline && resized && self.terminal.1 != 0;
        let mut physical_anchor = if inline { self.anchor } else { Some(0) };
        if inline {
            // Live lines are hard rows (DECAWM is disabled during paint), so
            // shrinking the width cannot insert soft rows before the caret.
            if recovering {
                if let Some(cursor) = self.resize_cursor.take() {
                    let anchor = cursor.min(rows - 1).saturating_sub(self.cursor_row);
                    ansi.absolute_anchor(anchor);
                    physical_anchor = Some(anchor);
                } else {
                    // Relative addressing follows the retained rows if the
                    // emulator moved the cursor while pulling history back.
                    ansi.anchor(self.cursor_row.min(rows - 1));
                    physical_anchor = physical_anchor.map(|anchor| {
                        let removed = (anchor + self.cursor_row).saturating_sub(rows - 1);
                        anchor.saturating_sub(removed).min(rows - 1)
                    });
                }
            } else {
                ansi.anchor(self.cursor_row.min(rows - 1));
            }
        } else if let ScreenMode::MainScreen { height } = options.screen {
            let anchor = self
                .resize_cursor
                .take()
                .map(|cursor| cursor.saturating_sub(self.cursor_row).min(rows - 1))
                .or(self.anchor.map(|anchor| anchor.min(rows - 1)))
                .unwrap_or_else(|| rows.saturating_sub(usize::from(height.max(1))));
            ansi.absolute_anchor(anchor);
            physical_anchor = Some(anchor);
        } else {
            ansi.absolute_anchor(0);
        }
        if reset {
            if matches!(options.screen, ScreenMode::MainScreen { .. }) {
                ansi.erase_rows(cols, grid.rows);
            } else {
                ansi.erase_down();
            }
            physical_anchor = physical_anchor.map(|anchor| (anchor + history.rows).min(rows - 1));
        }
        ansi.bytes.extend_from_slice(history.bytes);
        let retained = if reset { 0 } else { previous };
        if recovering && history.rows == 0 {
            // Repaint where the emulator left the live view. LF at the margin
            // would send stale rows into native history during resize.
            if let Some(anchor) = physical_anchor {
                let target = anchor.min(rows.saturating_sub(grid.rows));
                if target < anchor {
                    // Preceding rows may contain history. Keep this anchor and
                    // limit the repaint to its actual remaining window.
                    grid.truncate_rows(rows - anchor);
                }
            }
        } else if inline && grid.rows > retained {
            ansi.position(0, retained.saturating_sub(1));
            let growth = grid.rows - retained;
            let lines = if retained == 0 { growth - 1 } else { growth };
            ansi.linefeed(lines);
            ansi.anchor(grid.rows - 1);
            physical_anchor = physical_anchor.map(|anchor| anchor.min(rows.saturating_sub(grid.rows)));
        }
        if inline && grid.rows < retained {
            ansi.position(0, grid.rows);
            ansi.erase_down();
        }
        let old = (!reset && self.grid.cols == cols).then_some(&self.grid);
        ansi.diff(old, grid, !reset);
        #[cfg(feature = "inline-images")]
        if graphics_changed {
            self.graphics.draw(ansi, reset, writer);
        }
        let caret = caret.filter(|&(_, row, _)| row < grid.rows);
        if !options.alternate() && caret.is_none() {
            // With no hardware caret, park at the first live row. Terminals
            // can then discard the rows below it when the screen shrinks.
            ansi.position(0, 0);
        }
        if self.tint != tint {
            if let Some([r, g, b]) = tint {
                let _ = write!(ansi.bytes, "\x1b]12;#{r:02x}{g:02x}{b:02x}\x1b\\");
            } else {
                ansi.bytes.extend_from_slice(b"\x1b]112\x1b\\");
            }
        }
        ansi.finish(caret);
        writer.write_frame(&ansi.bytes)?;
        #[cfg(feature = "inline-images")]
        if graphics_changed {
            self.graphics.confirm(writer);
        }
        self.cursor_row = ansi.row;
        self.anchor = physical_anchor;
        self.terminal = terminal;
        self.caret = caret;
        self.tint = tint;
        std::mem::swap(&mut self.grid, grid);
        Ok(true)
    }

    pub(crate) fn reset_after_handoff(&mut self, cursor: Option<usize>) {
        self.terminal = (0, 0);
        self.cursor_row = 0;
        self.caret = None;
        self.tint = None;
        self.anchor = cursor;
        self.resize_cursor = None;
        #[cfg(feature = "inline-images")]
        {
            self.graphics = Default::default();
        }
    }

    pub(crate) fn exit(&self, options: TuiOptions) -> Vec<u8> {
        if self.grid.rows == 0 {
            return Vec::new();
        }
        let mut ansi = Ansi::default();
        ansi.begin(crate::ColorTier::NoColor, false);
        #[cfg(feature = "inline-images")]
        self.graphics.clear(&mut ansi);
        if options.alternate() {
            #[cfg(feature = "inline-images")]
            if self.graphics.has_live_pictures() {
                ansi.finish(None);
                return ansi.bytes;
            }
            return Vec::new();
        }
        ansi.anchor(self.cursor_row);
        match options.screen {
            ScreenMode::SplitFooter { exit: InlineExitPolicy::ClearLive, .. } => ansi.erase_down(),
            ScreenMode::SplitFooter { exit: InlineExitPolicy::PreserveLive, .. } => {
                ansi.position(0, self.grid.rows - 1);
                ansi.linefeed(1);
            }
            ScreenMode::MainScreen { .. } => ansi.erase_rows(self.grid.cols, self.grid.rows),
            ScreenMode::AlternateScreen => unreachable!(),
        }
        ansi.finish(None);
        ansi.bytes
    }
}
