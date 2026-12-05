use crate::TuiTheme;
use octara::prelude::*;
use octara::tui::{FrameBuffer, FrameCell, FrameDecoration, FrameStyle};
use std::sync::Arc;

pub(super) fn capture(screen: &vt100::Screen, theme: TuiTheme, focused: bool, selection: Option<((u16, u16), (u16, u16))>) -> FrameBuffer {
    let (height, width) = screen.size();
    let (height, width) = (height.get(), width.get());
    let mut frame = FrameBuffer::new(width, height);
    let caret = (focused && !screen.hide_cursor() && screen.scrollback() == 0).then(|| screen.cursor_position());
    let selection = selection.map(|(a, b)| a.min(b)..=a.max(b));
    for row in 0..height {
        for col in 0..width {
            let Some(cell) = screen.cell(row, col) else { continue };
            if cell.is_wide_continuation() {
                continue;
            }
            let cursor_here = caret == Some((row, col));
            let highlighted = selection.as_ref().is_some_and(|selection| selection.contains(&(row, col)));
            let contents = cell.contents();
            let glyph = contents.chars().next().unwrap_or(' ');
            let foreground = color(cell.fgcolor(), theme.primary);
            let background = if highlighted { theme.selection } else { color(cell.bgcolor(), theme.canvas) };
            let value = FrameCell { glyph, foreground, background };
            let mut style = FrameStyle::empty();
            style.set(FrameStyle::BOLD, cell.bold());
            style.set(FrameStyle::DIM, cell.dim());
            style.set(FrameStyle::ITALIC, cell.italic());
            style.set(FrameStyle::UNDERLINE, cell.underline());
            style.set(FrameStyle::INVERSE, cell.inverse() ^ cursor_here);
            let grapheme = (contents.len() > glyph.len_utf8()).then(|| Arc::<str>::from(contents));
            if style.is_empty() && grapheme.is_none() && !cell.is_wide() {
                frame.set(col, row, value);
            } else {
                frame.set_decorated(col, row, value, FrameDecoration { grapheme, columns: if cell.is_wide() { 2 } else { 1 }, style });
            }
        }
    }
    frame
}

fn color(input: vt100::Color, default: Color) -> Color {
    match input {
        vt100::Color::Default => default,
        vt100::Color::Rgb(r, g, b) => rgb((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)),
        vt100::Color::Idx(index) if index < 16 => rgb([
            0x000000, 0x800000, 0x008000, 0x808000, 0x000080, 0x800080, 0x008080, 0xc0c0c0, 0x808080, 0xff0000, 0x00ff00, 0xffff00,
            0x0000ff, 0xff00ff, 0x00ffff, 0xffffff,
        ][usize::from(index)]),
        vt100::Color::Idx(index) if index < 232 => {
            let index = u32::from(index - 16);
            let scale = |n| if n == 0 { 0 } else { 55 + 40 * n };
            rgb((scale(index / 36) << 16) | (scale(index / 6 % 6) << 8) | scale(index % 6))
        }
        vt100::Color::Idx(index) => rgb((8 + u32::from(index - 232) * 10) * 0x010101),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU16;

    #[test]
    fn vt_styles_and_wide_graphemes_are_kept_in_the_canvas() {
        let nonzero = |n| NonZeroU16::new(n).unwrap();
        let mut parser = vt100::Parser::new(nonzero(4), nonzero(8), 20);
        parser.process("\x1b[1;31m中e\u{301}\x1b[0m".as_bytes());
        let frame = capture(parser.screen(), TuiTheme::for_scheme(ColorScheme::Dark), false, None);
        assert_eq!(frame.decoration(0, 0).unwrap().columns, 2);
        assert!(frame.decoration(0, 0).unwrap().style.contains(FrameStyle::BOLD));
        assert!(frame.get(1, 0).is_none());
        assert_eq!(frame.decoration(2, 0).unwrap().grapheme.as_deref(), Some("e\u{301}"));
    }
}
