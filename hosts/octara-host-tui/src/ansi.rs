use crate::cell::{self, Cell, ColorTier, Grid};
use std::io::{self, Write};

pub(crate) const BEGIN: &[u8] = b"\x1b[?2026h\x1b[?25l\x1b[?7l";
pub(crate) const END: &[u8] = b"\x1b[0m\x1b[?7h\x1b[?2026l";
pub(crate) const CLEAR_DOWN: &[u8] = b"\x1b[J";

/// Submits an entire synchronized terminal frame.
/// A transport can resume a short write before submitting another frame.
pub trait FrameWriter {
    fn write_frame(&mut self, frame: &[u8]) -> io::Result<()>;

    /// Sends an out-of-band terminal command. A buffered renderer can decline it.
    fn write_control(&mut self, _command: &[u8]) -> io::Result<bool> {
        Ok(false)
    }

    /// Permits the clipboard sink to use the local desktop clipboard.
    fn local_clipboard(&self) -> bool {
        false
    }

    /// Temporarily restores the terminal around foreground work.
    fn suspend(&mut self, _cleanup: &[u8], _work: &mut dyn FnMut()) -> io::Result<Option<(u16, u16)>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// Extends the restoration sequence with the graphics session's live IDs.
    #[cfg(feature = "inline-images")]
    fn graphics_cleanup(&mut self, _commands: &[u8]) {}

    /// Receives terminal cleanup when a window closes or its engine drops.
    fn close(&mut self, _cleanup: &[u8]) {}
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorShape {
    #[default]
    Bar,
    Block,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Style {
    fg: u32,
    bg: u32,
    attrs: u16,
    underline: u32,
}

#[derive(Default)]
pub(crate) struct Ansi {
    pub bytes: Vec<u8>,
    pub row: usize,
    col: usize,
    style: Style,
    tier: ColorTier,
    repeat: bool,
    styled_underlines: bool,
}

impl Ansi {
    pub(crate) fn begin(&mut self, tier: ColorTier, repeat: bool) {
        self.bytes.clear();
        self.bytes.extend_from_slice(BEGIN);
        self.tier = tier;
        self.repeat = repeat;
        self.style = Style::default();
    }

    pub(crate) fn set_styled_underlines(&mut self, supported: bool) {
        self.styled_underlines = supported;
    }

    pub(crate) fn anchor(&mut self, row: usize) {
        if row != 0 {
            let _ = write!(self.bytes, "\x1b[{row}A");
        }
        self.bytes.push(b'\r');
        self.row = 0;
        self.col = 0;
    }

    pub(crate) fn absolute_anchor(&mut self, row: usize) {
        let _ = write!(self.bytes, "\x1b[{};1H", row + 1);
        self.row = 0;
        self.col = 0;
    }

    pub(crate) fn position(&mut self, x: usize, y: usize) {
        let rows = self.row.abs_diff(y);
        if rows != 0 {
            let direction = if y > self.row { 'B' } else { 'A' };
            let _ = write!(self.bytes, "\x1b[{rows}{direction}");
            self.row = y;
        }
        if self.col != x {
            let _ = write!(self.bytes, "\x1b[{}G", x + 1);
            self.col = x;
        }
    }

    pub(crate) fn erase_down(&mut self) {
        self.set_style(Style::default());
        self.bytes.extend_from_slice(CLEAR_DOWN);
    }

    pub(crate) fn erase_rows(&mut self, columns: usize, rows: usize) {
        self.set_style(Style::default());
        for row in 0..rows {
            self.position(0, row);
            let _ = write!(self.bytes, "\x1b[{columns}X");
        }
        self.position(0, 0);
    }

    pub(crate) fn linefeed(&mut self, count: usize) {
        for _ in 0..count {
            self.bytes.extend_from_slice(b"\r\n");
        }
        self.col = 0;
    }

    pub(crate) fn history_row(&mut self, grid: &Grid, y: usize) {
        let row = grid.row(y);
        let end = row.iter().rposition(|&cell| cell != Cell::default()).map_or(0, |x| x + 1);
        self.span(grid, row, 0, end, false);
        self.bytes.extend_from_slice(b"\x1b[0m\r\n");
        self.style = Style::default();
        self.col = 0;
    }

    pub(crate) fn history_row_in(&mut self, grid: &Grid, y: usize, cols: usize) -> usize {
        if grid.cols <= cols {
            self.history_row(grid, y);
            return 1;
        }
        let row = grid.row(y);
        let end = row.iter().rposition(|&cell| cell != Cell::default()).map_or(0, |x| x + 1);
        let mut start = 0;
        let mut lines = 0;
        loop {
            let mut next = (start + cols).min(end);
            if row.get(next).is_some_and(|cell| cell.attrs & cell::CONTINUATION != 0) {
                next -= 1;
            }
            if next == start && start < end {
                // A one-column terminal cannot display this two-column cluster.
                self.bytes.push(b' ');
                next += 2;
            } else {
                self.span(grid, row, start, next, false);
            }
            self.bytes.extend_from_slice(b"\x1b[0m\r\n");
            self.style = Style::default();
            self.col = 0;
            lines += 1;
            if next >= end {
                return lines;
            }
            start = next;
        }
    }

    pub(crate) fn diff(&mut self, previous: Option<&Grid>, current: &Grid, unchanged: bool) {
        for y in 0..current.rows {
            let row = current.row(y);
            let old = previous.filter(|p| p.cols == current.cols && y < p.rows);
            if unchanged && old.is_some_and(|p| p.row_versions[y] == current.row_versions[y]) {
                continue;
            }
            let has_handles = current.row_has_handles(y) || old.is_some_and(|grid| grid.row_has_handles(y));
            let old = old.map(|grid| (grid, grid.row(y)));
            let equal = |x: usize| old.map_or(row[x] == Cell::default(), |(grid, prior)| equal_cell(grid, current, prior[x], row[x]));
            let mut x = 0;
            while x < row.len() {
                const BLOCK: usize = 8;
                if x + BLOCK <= row.len()
                    && let Some((_, prior)) = old
                    && equal_plain_block(&prior[x..x + BLOCK], &row[x..x + BLOCK], has_handles)
                {
                    x += BLOCK;
                    continue;
                }
                if equal(x) {
                    x += 1;
                    continue;
                }
                let start = if row[x].attrs & cell::CONTINUATION != 0 { x - 1 } else { x };
                x += 1;
                while x < row.len() && (!equal(x) || row[x].attrs & cell::CONTINUATION != 0) {
                    x += 1;
                }
                self.position(start, y);
                self.span(current, row, start, x, true);
            }
        }
    }

    fn set_style(&mut self, new: Style) {
        let old = self.style;
        if old == new {
            return;
        }
        if old.attrs != new.attrs {
            self.bytes.extend_from_slice(b"\x1b[0");
            for (flag, sgr) in [(cell::BOLD, ";1"), (cell::DIM, ";2"), (cell::ITALIC, ";3"), (cell::REVERSE, ";7"), (cell::STRIKE, ";9")] {
                if new.attrs & flag != 0 {
                    self.bytes.extend_from_slice(sgr.as_bytes());
                }
            }
            let decoration = new.attrs & cell::RICH_UNDERLINE;
            let underline = if decoration != 0 && self.styled_underlines {
                match decoration {
                    cell::CURLY_UNDERLINE => b";4:3".as_slice(),
                    cell::DOTTED_UNDERLINE => b";4:4".as_slice(),
                    cell::DASHED_UNDERLINE => b";4:5".as_slice(),
                    _ => b";4:1".as_slice(),
                }
            } else if new.attrs & cell::UNDERLINE != 0 || decoration != 0 {
                b";4".as_slice()
            } else {
                b"".as_slice()
            };
            self.bytes.extend_from_slice(underline);
            self.bytes.push(b'm');
        }
        if new.underline != 0 && (old.attrs != new.attrs || old.underline != new.underline) {
            let [r, g, b] = cell::channels(new.underline);
            let _ = write!(self.bytes, "\x1b[58;2;{r};{g};{b}m");
        } else if old.attrs == new.attrs && old.underline != 0 && new.underline == 0 {
            self.bytes.extend_from_slice(b"\x1b[59m");
        }
        for (old_color, color, code) in [(old.fg, new.fg, 38), (old.bg, new.bg, 48)] {
            if (old.attrs != new.attrs && color != 0) || (old.attrs == new.attrs && old_color != color) {
                if color == 0 {
                    let _ = write!(self.bytes, "\x1b[{}m", code + 1);
                } else if self.tier == ColorTier::TrueColor {
                    let [r, g, b] = cell::channels(color);
                    let _ = write!(self.bytes, "\x1b[{code};2;{r};{g};{b}m");
                } else if self.tier == ColorTier::Ansi256 {
                    let _ = write!(self.bytes, "\x1b[{code};5;{color}m");
                } else if self.tier == ColorTier::Ansi16 {
                    let index = color - 1;
                    let base = if code == 38 { 30 } else { 40 };
                    let sgr = base + index % 8 + 60 * (index / 8);
                    let _ = write!(self.bytes, "\x1b[{sgr}m");
                }
            }
        }
        self.style = new;
    }

    fn span(&mut self, grid: &Grid, row: &[Cell], start: usize, end: usize, erase: bool) {
        let mut active_link = 0;
        let mut x = start;
        while x < end {
            let candidate = row[x];
            if candidate.attrs & cell::CONTINUATION != 0 {
                x += 1;
                continue;
            }
            let link = candidate.link();
            if link != active_link {
                self.set_link(grid.url(candidate).map(AsRef::as_ref));
                active_link = link;
            }
            let color = |packed| match self.tier {
                ColorTier::NoColor => 0,
                ColorTier::Ansi256 if packed != 0 => u32::from(cell::indexed(packed)),
                ColorTier::Ansi16 if packed != 0 => 1 + u32::from(cell::ansi16(packed)),
                _ => packed,
            };
            let underline =
                if self.styled_underlines && self.tier == ColorTier::TrueColor { grid.underline_color(candidate).unwrap_or(0) } else { 0 };
            self.set_style(Style {
                fg: color(candidate.fg),
                bg: color(candidate.bg),
                attrs: candidate.attrs & cell::STYLE_MASK,
                underline,
            });

            let run = &row[x..end];
            if erase && candidate == Cell::default() && run.len() >= 4 && run.iter().all(|&c| c == candidate) {
                let _ = write!(self.bytes, "\x1b[{}X", run.len());
                break;
            }
            if candidate.grapheme < 128 {
                self.bytes.push(candidate.grapheme as u8);
            } else if let Some(grapheme) = grid.graphemes.get(candidate.grapheme) {
                self.bytes.extend_from_slice(grapheme.as_bytes());
            } else if let Some(ch) = char::from_u32(candidate.grapheme) {
                self.bytes.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
            }
            let width = if candidate.attrs & cell::WIDE == 0 { 1 } else { 2 };
            let mut advance = width;
            if self.repeat && width == 1 && candidate.flags & 15 != 0 {
                let repeats = run[1..].iter().take_while(|&&next| next == candidate).count();
                if repeats >= 5 {
                    let _ = write!(self.bytes, "\x1b[{repeats}b");
                    advance += repeats;
                }
            }
            x += advance;
            // Autowrap is disabled. At the margin the physical cursor stays
            // in the final column, including after printing a wide cluster.
            self.col = (self.col + advance).min(grid.cols - 1);
        }
        if active_link != 0 {
            self.set_link(None);
        }
    }

    fn set_link(&mut self, link: Option<&str>) {
        self.bytes.extend_from_slice(b"\x1b]8;;");
        if let Some(link) = link {
            self.bytes.extend_from_slice(link.as_bytes());
        }
        self.bytes.extend_from_slice(b"\x1b\\");
    }

    pub(crate) fn finish(&mut self, caret: Option<(usize, usize, CursorShape)>) {
        if let Some((x, y, shape)) = caret {
            self.position(x, y);
            self.bytes.extend_from_slice(match shape {
                CursorShape::Bar => b"\x1b[6 q\x1b[?25h",
                CursorShape::Block => b"\x1b[2 q\x1b[?25h",
            });
        }
        self.bytes.extend_from_slice(END);
    }
}

#[inline]
fn equal_plain_block(a: &[Cell], b: &[Cell], has_handles: bool) -> bool {
    fn bytes(cells: &[Cell]) -> &[u8] {
        // Cell is repr(C), has no padding and initializes all sixteen bytes.
        unsafe { std::slice::from_raw_parts(cells.as_ptr().cast(), std::mem::size_of_val(cells)) }
    }
    bytes(a) == bytes(b) && (!has_handles || !a.iter().any(|cell| cell.is_complex()))
}

fn equal_cell(previous: &Grid, current: &Grid, a: Cell, b: Cell) -> bool {
    if !equal_bits(&a, &b) {
        return false;
    }
    !a.is_complex()
        || (previous.graphemes.get(a.grapheme) == current.graphemes.get(b.grapheme)
            && previous.url(a) == current.url(b)
            && previous.underline_color(a) == current.underline_color(b))
}

#[inline]
pub(crate) fn equal_bits(a: &Cell, b: &Cell) -> bool {
    #[cfg(target_arch = "aarch64")]
    {
        use std::arch::aarch64::*;
        // Cell has 16 initialized bytes with no padding. Loads need no alignment.
        unsafe {
            let a = vld1q_u8(std::ptr::from_ref(a).cast());
            let b = vld1q_u8(std::ptr::from_ref(b).cast());
            vminvq_u8(vceqq_u8(a, b)) == u8::MAX
        }
    }
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::*;
        // SSE2 is baseline on x86_64. Both inputs reference 16 initialized bytes.
        unsafe {
            let a = _mm_loadu_si128(std::ptr::from_ref(a).cast());
            let b = _mm_loadu_si128(std::ptr::from_ref(b).cast());
            _mm_movemask_epi8(_mm_cmpeq_epi8(a, b)) == 0xffff
        }
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        a == b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_blocks_with_live_handles_still_need_arena_comparison() {
        let mut cells = [Cell::default(); 8];
        assert!(equal_plain_block(&cells, &cells, false));
        assert!(equal_plain_block(&cells, &cells, true));
        cells[7].grapheme = 1 << 31;
        assert!(!equal_plain_block(&cells, &cells, true));
    }
}
