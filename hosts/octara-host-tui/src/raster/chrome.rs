use super::{Area, Raster, alpha};
use crate::cell::{self, Cell};
use octara::tui::{BorderStyle, BorderTitle, FrameBuffer, TitleAlignment};
use octara_core::model::theme::Color;
use unicode_segmentation::UnicodeSegmentation;

impl Raster<'_> {
    pub(super) fn outline(&mut self, rect: Area, visible: Area, color: Color, border: BorderStyle) {
        let right = rect.right - 1;
        let bottom = rect.bottom - 1;
        if border == BorderStyle::LeftBar {
            if visible.x == rect.x && rect.x < visible.right {
                for y in visible.y..visible.bottom {
                    if self.grid.touched(y as usize) {
                        let (x, y) = (rect.x as usize, y as usize);
                        let bg = self.grid.cell(x, y).bg;
                        let fg = cell::composite(color, bg, self.canvas);
                        self.grid.draw(x, y, "▎", 1, Cell { fg, bg, ..Cell::default() });
                    }
                }
            }
            return;
        }
        if right <= rect.x || bottom <= rect.y {
            return;
        }
        for y in visible.y..visible.bottom {
            if !self.grid.touched(y as usize) {
                continue;
            }
            for x in visible.x..visible.right {
                let horizontal = y == rect.y || y == bottom;
                let vertical = x == rect.x || x == right;
                if horizontal || vertical {
                    let edges = u16::from(vertical && y > rect.y)
                        | u16::from(horizontal && x < right) << 1
                        | u16::from(vertical && y < bottom) << 2
                        | u16::from(horizontal && x > rect.x) << 3;
                    let fg = cell::composite(color, self.grid.cell(x as usize, y as usize).bg, self.canvas);
                    self.grid.border(x as usize, y as usize, edges, border, fg);
                }
            }
        }
    }

    pub(super) fn title(&mut self, rect: Area, visible: Area, color: Color, title: &BorderTitle) {
        let max = (rect.right - rect.x - 4).max(0) as usize;
        if max == 0 || rect.y < visible.y || rect.y >= visible.bottom || !self.grid.touched(rect.y as usize) {
            return;
        }
        let glyphs = || {
            title.text.graphemes(true).filter(|glyph| !glyph.chars().any(char::is_control)).map(|glyph| self.measure.policy.glyph(glyph))
        };
        let mut width = 0;
        for (_, count) in glyphs() {
            if width + count > max {
                break;
            }
            width += count;
        }
        if width == 0 {
            return;
        }
        let position = match title.alignment {
            TitleAlignment::Left => 0,
            TitleAlignment::Center => (max - width) / 2,
            TitleAlignment::Right => max - width,
        };
        let mut x = rect.x + 1 + position as i32;
        let width = width as i32;
        let end = x + width + 2;
        let policy = self.measure.policy;
        let glyphs = title.text.graphemes(true).filter(|glyph| !glyph.chars().any(char::is_control)).map(|glyph| policy.glyph(glyph));
        for (glyph, count) in std::iter::once((" ", 1)).chain(glyphs) {
            if x + count as i32 > end - 1 {
                break;
            }
            self.title_glyph(visible, x, rect.y, glyph, count, color);
            x += count as i32;
        }
        self.title_glyph(visible, x, rect.y, " ", 1, color);
    }

    fn title_glyph(&mut self, visible: Area, x: i32, y: i32, glyph: &str, width: usize, color: Color) {
        if width != 0 && visible.contains(x, y) && x + width as i32 <= visible.right {
            let (x, y) = (x as usize, y as usize);
            let bg = self.grid.cell(x, y).bg;
            let fg = cell::composite(color, bg, self.canvas);
            self.grid.draw(x, y, glyph, width, Cell { fg, bg, ..Cell::default() });
        }
    }

    pub(super) fn frame_buffer(&mut self, frame: &FrameBuffer, rect: Area, visible: Area, opacity: f32) {
        let (columns, rows) = frame.size();
        let area = Area { x: rect.x, y: rect.y, right: rect.x + i32::from(columns), bottom: rect.y + i32::from(rows) }.intersect(visible);
        for y in area.y..area.bottom {
            if !self.grid.touched(y as usize) {
                continue;
            }
            for x in area.x..area.right {
                let Some(cell) = frame.get((x - rect.x) as u16, (y - rect.y) as u16) else { continue };
                if cell.glyph.is_control() {
                    continue;
                }
                let mut bytes = [0; 4];
                let (glyph, width) = self.measure.policy.glyph(cell.glyph.encode_utf8(&mut bytes));
                if width != 1 {
                    continue;
                }
                let (x, y) = (x as usize, y as usize);
                let bg = cell::composite(alpha(cell.background, opacity), self.grid.cell(x, y).bg, self.canvas);
                let fg = cell::composite(alpha(cell.foreground, opacity), bg, self.canvas);
                self.grid.draw(x, y, glyph, 1, Cell { fg, bg, ..Cell::default() });
            }
        }
    }
}
