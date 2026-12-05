use octara::tui::BorderStyle;
use octara_core::model::theme::Color;

pub(crate) const BOLD: u16 = 1;
pub(crate) const ITALIC: u16 = 2;
pub(crate) const DIM: u16 = 4;
pub(crate) const UNDERLINE: u16 = 8;
pub(crate) const STRAIGHT_UNDERLINE: u16 = 16;
pub(crate) const CURLY_UNDERLINE: u16 = 512;
pub(crate) const DOTTED_UNDERLINE: u16 = 1024;
pub(crate) const DASHED_UNDERLINE: u16 = CURLY_UNDERLINE | DOTTED_UNDERLINE;
pub(crate) const RICH_UNDERLINE: u16 = STRAIGHT_UNDERLINE | DASHED_UNDERLINE;
const UNDERLINE_COLOR_SHIFT: u32 = 11;
const UNDERLINE_COLOR_MASK: u16 = u16::MAX << UNDERLINE_COLOR_SHIFT;
pub(crate) const STRIKE: u16 = 32;
pub(crate) const REVERSE: u16 = 64;
pub(crate) const WIDE: u16 = 128;
pub(crate) const CONTINUATION: u16 = 256;
pub(crate) const STYLE_MASK: u16 = 127 | RICH_UNDERLINE;
const ARENA: u32 = 1 << 31;
const RGB: u32 = 1 << 24;
const BORDER_MASK: u16 = 15;
const LINK_SHIFT: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Cell {
    pub grapheme: u32,
    pub fg: u32,
    pub bg: u32,
    pub attrs: u16,
    pub flags: u16,
}

const _: () = assert!(size_of::<Cell>() == 16);

impl Default for Cell {
    fn default() -> Self {
        Self { grapheme: ' ' as u32, fg: 0, bg: 0, attrs: 0, flags: 0 }
    }
}

impl Cell {
    pub(crate) fn is_complex(self) -> bool {
        self.grapheme & ARENA != 0 || self.flags >> LINK_SHIFT != 0 || self.attrs & UNDERLINE_COLOR_MASK != 0
    }

    pub(crate) fn link(self) -> usize {
        usize::from(self.flags >> LINK_SHIFT)
    }
}

pub use octara::tui::ColorTier;

pub(crate) fn composite(color: Color, bg: u32, canvas: Color) -> u32 {
    let [r, g, b, a] = color.components;
    if a >= 1.0 {
        return pack_rgb([r, g, b]);
    }
    if a <= 0.0 && bg != 0 {
        return bg;
    }
    let under = if bg == 0 {
        let [r, g, b, _] = canvas.components;
        [r, g, b]
    } else {
        channels(bg).map(|c| f32::from(c) / 255.0)
    };
    let a = a.clamp(0.0, 1.0);
    pack_rgb(std::array::from_fn(|i| [r, g, b][i] * a + under[i] * (1.0 - a)))
}

fn pack_rgb(components: [f32; 3]) -> u32 {
    let [r, g, b] = components.map(|component| (component.clamp(0.0, 1.0) * 255.0).round() as u32);
    RGB | (r << 16) | (g << 8) | b
}

pub(crate) fn channels(color: u32) -> [u8; 3] {
    [(color >> 16) as u8, (color >> 8) as u8, color as u8]
}

/// Nearest entry in the fixed xterm cube or grayscale ramp.
pub(crate) fn indexed(color: u32) -> u8 {
    let rgb = channels(color).map(i32::from);
    let levels = [0, 95, 135, 175, 215, 255];
    let indices = rgb.map(|c| (0..6).min_by_key(|&i| (levels[i] - c).abs()).unwrap_or(0));
    let distance = |values: [i32; 3]| values.into_iter().zip(rgb).map(|(a, b)| (a - b).pow(2)).sum::<i32>();
    let gray = ((rgb.iter().sum::<i32>() - 24 + 15) / 30).clamp(0, 23);
    if distance([8 + 10 * gray; 3]) < distance(indices.map(|i| levels[i])) {
        232 + gray as u8
    } else {
        16 + (36 * indices[0] + 6 * indices[1] + indices[2]) as u8
    }
}

pub(crate) fn ansi16(color: u32) -> u8 {
    const PALETTE: [[i32; 3]; 16] = [
        [0, 0, 0],
        [128, 0, 0],
        [0, 128, 0],
        [128, 128, 0],
        [0, 0, 128],
        [128, 0, 128],
        [0, 128, 128],
        [192, 192, 192],
        [128, 128, 128],
        [255, 0, 0],
        [0, 255, 0],
        [255, 255, 0],
        [0, 0, 255],
        [255, 0, 255],
        [0, 255, 255],
        [255, 255, 255],
    ];
    let rgb = channels(color).map(i32::from);
    (0..16).min_by_key(|&index| PALETTE[index].into_iter().zip(rgb).map(|(a, b)| (a - b).pow(2)).sum::<i32>()).unwrap_or(0) as u8
}

#[derive(Default)]
pub(crate) struct GraphemeArena {
    bytes: String,
    ranges: Vec<(usize, usize)>,
}

impl GraphemeArena {
    fn reset(&mut self) {
        self.bytes.clear();
        self.ranges.clear();
    }

    fn insert(&mut self, grapheme: &str) -> u32 {
        if let [ascii @ 0..=127] = grapheme.as_bytes() {
            return u32::from(*ascii);
        }
        let mut chars = grapheme.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            return c as u32;
        }
        let start = self.bytes.len();
        self.bytes.push_str(grapheme);
        let index = self.ranges.len() as u32;
        self.ranges.push((start, self.bytes.len()));
        ARENA | index
    }

    pub(crate) fn get(&self, handle: u32) -> Option<&str> {
        if handle & ARENA == 0 {
            return None;
        }
        let (start, end) = self.ranges[(handle & !ARENA) as usize];
        Some(&self.bytes[start..end])
    }
}

#[derive(Default)]
pub(crate) struct Grid {
    pub cols: usize,
    pub rows: usize,
    cells: Vec<Cell>,
    pub graphemes: GraphemeArena,
    links: Vec<std::sync::Arc<str>>,
    underline_colors: [u32; 31],
    underline_color_count: usize,
    damage: Vec<u64>,
    complex: Vec<bool>,
    pub(crate) row_versions: Vec<u64>,
}

impl Grid {
    pub(crate) fn resize(&mut self, cols: usize, rows: usize) {
        self.cols = cols;
        self.rows = rows;
        self.cells.resize(cols * rows, Cell::default());
        self.damage.resize(rows.div_ceil(64), 0);
        self.complex.resize(rows, false);
        self.row_versions.resize(rows, 0);
    }

    pub(crate) fn truncate_rows(&mut self, rows: usize) {
        if rows < self.rows {
            self.resize(self.cols, rows);
        }
    }

    pub(crate) fn reset(&mut self, cols: usize, rows: usize, version: u64) {
        self.resize(cols, rows);
        self.cells.fill(Cell::default());
        self.graphemes.reset();
        self.links.clear();
        self.underline_color_count = 0;
        self.damage.fill(u64::MAX);
        self.complex.fill(false);
        self.row_versions.fill(version);
    }

    pub(crate) fn row(&self, y: usize) -> &[Cell] {
        &self.cells[y * self.cols..(y + 1) * self.cols]
    }

    pub(crate) fn cell(&self, x: usize, y: usize) -> Cell {
        self.cells[y * self.cols + x]
    }

    pub(crate) fn touched(&self, y: usize) -> bool {
        self.damage[y / 64] & (1 << (y % 64)) != 0
    }

    pub(crate) fn retain_rows(&mut self, other: &Self, damage: &[u64], version: u64) {
        self.resize(other.cols, other.rows);
        self.graphemes.reset();
        self.links.clear();
        self.underline_color_count = 0;
        self.damage.copy_from_slice(damage);
        self.row_versions.copy_from_slice(&other.row_versions);

        for y in 0..self.rows {
            let start = y * self.cols;
            let end = start + self.cols;
            if self.touched(y) {
                self.cells[start..end].fill(Cell::default());
                self.complex[y] = false;
                self.row_versions[y] = version;
            } else {
                let row = other.row(y);
                self.cells[start..end].copy_from_slice(row);
                self.complex[y] = other.complex[y];
                if !other.complex[y] {
                    continue;
                }
                for (i, &cell) in row.iter().enumerate().filter(|(_, cell)| cell.is_complex()) {
                    let mut cell = cell;
                    if let Some(grapheme) = other.graphemes.get(cell.grapheme) {
                        cell.grapheme = self.graphemes.insert(grapheme);
                    }
                    if let Some(url) = other.url(cell) {
                        let link = self.add_link(url);
                        cell.flags = (cell.flags & BORDER_MASK) | link;
                    }
                    if let Some(color) = other.underline_color(cell) {
                        cell.attrs = (cell.attrs & !UNDERLINE_COLOR_MASK) | self.add_underline_color(color);
                    }
                    self.cells[start + i] = cell;
                }
            }
        }
    }

    pub(crate) fn add_underline_color(&mut self, color: u32) -> u16 {
        let used = &self.underline_colors[..self.underline_color_count];
        if let Some(index) = used.iter().position(|&current| current == color) {
            return ((index + 1) as u16) << UNDERLINE_COLOR_SHIFT;
        }
        let Some(slot) = self.underline_colors.get_mut(self.underline_color_count) else { return 0 };
        *slot = color;
        self.underline_color_count += 1;
        (self.underline_color_count as u16) << UNDERLINE_COLOR_SHIFT
    }

    pub(crate) fn underline_color(&self, cell: Cell) -> Option<u32> {
        let index = usize::from(cell.attrs >> UNDERLINE_COLOR_SHIFT).checked_sub(1)?;
        self.underline_colors[..self.underline_color_count].get(index).copied()
    }

    pub(crate) fn add_link(&mut self, url: &std::sync::Arc<str>) -> u16 {
        // OSC parameters must never contain a terminal control character.
        if url.chars().any(char::is_control) {
            return 0;
        }
        if let Some(index) = self.links.iter().position(|candidate| candidate == url) {
            return ((index + 1) as u16) << LINK_SHIFT;
        }
        if self.links.len() >= usize::from(u16::MAX >> LINK_SHIFT) {
            return 0;
        }
        self.links.push(url.clone());
        (self.links.len() as u16) << LINK_SHIFT
    }

    pub(crate) fn url(&self, cell: Cell) -> Option<&std::sync::Arc<str>> {
        self.links.get(cell.link().checked_sub(1)?)
    }

    fn clear_wide(&mut self, i: usize) {
        let neighbor = match self.cells[i].attrs & (WIDE | CONTINUATION) {
            WIDE => i + 1,
            CONTINUATION => i - 1,
            _ => return,
        };
        for index in [i, neighbor] {
            let bg = self.cells[index].bg;
            self.cells[index] = Cell { bg, ..Cell::default() };
        }
    }

    pub(crate) fn background(&mut self, y: usize, left: usize, right: usize, color: Color, canvas: Color) {
        if left >= right {
            return;
        }
        let start = y * self.cols + left;
        let end = y * self.cols + right;
        // A clipped fill replaces complete wide glyphs it intersects, including
        // the other half of a glyph extending across either edge of the fill.
        self.clear_wide(start);
        self.clear_wide(end - 1);
        let row = &mut self.cells[start..end];
        let mut under = row[0].bg;
        let mut bg = composite(color, under, canvas);
        if row.iter().all(|cell| cell.bg == under) {
            row.fill(Cell { bg, ..Cell::default() });
        } else {
            for cell in row {
                if cell.bg != under {
                    under = cell.bg;
                    bg = composite(color, under, canvas);
                }
                *cell = Cell { bg, ..Cell::default() };
            }
        }
    }

    pub(crate) fn tint(&mut self, y: usize, columns: std::ops::Range<usize>, color: Color, canvas: Color, text: Color, oklab: bool) {
        let std::ops::Range { start: left, end: right } = columns;
        let row = &mut self.cells[y * self.cols..(y + 1) * self.cols];
        let left = left - usize::from(row[left].attrs & CONTINUATION != 0);
        let right = right + usize::from(row[right - 1].attrs & WIDE != 0);
        let mix = |packed, fallback| {
            if !oklab {
                return composite(color, packed, fallback);
            }
            let under = if packed == 0 {
                fallback
            } else {
                let [r, g, b] = channels(packed).map(|component| f32::from(component) / 255.0);
                Color::new([r, g, b, 1.0])
            };
            composite(octara::tui::mix_oklab(under, color, color.components[3]), 0, fallback)
        };
        let mut previous = None;
        for cell in &mut row[left..right] {
            let key = (cell.fg, cell.bg);
            let (fg, bg) = match previous {
                Some((old, colors)) if old == key => colors,
                _ => {
                    let colors = (mix(cell.fg, text), mix(cell.bg, canvas));
                    previous = Some((key, colors));
                    colors
                }
            };
            cell.fg = fg;
            cell.bg = bg;
        }
    }

    pub(crate) fn emphasize(&mut self, y: usize, left: usize, right: usize) {
        for cell in &mut self.cells[y * self.cols + left..y * self.cols + right] {
            cell.attrs |= REVERSE;
        }
    }

    pub(crate) fn draw(&mut self, x: usize, y: usize, grapheme: &str, width: usize, mut cell: Cell) {
        let i = y * self.cols + x;
        self.clear_wide(i);
        cell.grapheme = self.graphemes.insert(grapheme);
        self.complex[y] |= cell.is_complex();
        if width == 2 {
            debug_assert!(x + 1 < self.cols);
            self.clear_wide(i + 1);
            self.cells[i + 1] = Cell { grapheme: 0, attrs: cell.attrs | CONTINUATION, ..cell };
            cell.attrs |= WIDE;
        }
        self.cells[i] = cell;
    }

    pub(crate) fn border(&mut self, x: usize, y: usize, edges: u16, border: BorderStyle, fg: u32) {
        let i = y * self.cols + x;
        self.clear_wide(i);
        let cell = &mut self.cells[i];
        let edges = (cell.flags & BORDER_MASK) | edges;
        // N, E, S, W in that order.
        let glyphs = match border {
            BorderStyle::Rounded => " ╵╶╰╷│╭├╴╯─┴╮┤┬┼",
            BorderStyle::Heavy => " ╹╺┗╻┃┏┣╸┛━┻┓┫┳╋",
            BorderStyle::Double => " ╵╶╚╷║╔╠╴╝═╩╗╣╦╬",
            _ => " ╵╶└╷│┌├╴┘─┴┐┤┬┼",
        };
        cell.grapheme = glyphs.chars().nth(usize::from(edges)).unwrap_or(' ') as u32;
        cell.fg = fg;
        cell.attrs = 0;
        cell.flags = edges;
    }
}
