use crate::FrameWriter;
use std::{cell::RefCell, io, rc::Rc};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Default, Debug)]
pub(super) struct MockCell {
    glyph: String,
    attrs: String,
    href: String,
    continuation: bool,
}

type SavedScreen = (Vec<Vec<MockCell>>, (usize, usize));

pub(super) struct MockTerminal {
    pub cols: usize,
    pub rows: usize,
    pub cursor: (usize, usize),
    pub scrollback: Vec<String>,
    pub writes: usize,
    pub controls: Vec<Vec<u8>>,
    pub begins: usize,
    pub ends: usize,
    pub visible: bool,
    pub shape: usize,
    pub paste: bool,
    pub focus: bool,
    pub kitty: bool,
    pub mouse: bool,
    pub alternate: bool,
    pub grapheme: bool,
    main: Option<SavedScreen>,
    grid: Vec<Vec<MockCell>>,
    sgr: String,
    href: String,
    last: String,
    wrap: bool,
    deferred_wrap: bool,
    synchronized: bool,
}

#[derive(Clone)]
pub(super) struct Mock(pub Rc<RefCell<MockTerminal>>);

impl Mock {
    pub fn new(cols: usize, rows: usize) -> Self {
        Self(Rc::new(RefCell::new(MockTerminal {
            cols,
            rows,
            grid: vec![vec![MockCell::default(); cols]; rows],
            cursor: (0, 0),
            scrollback: Vec::new(),
            writes: 0,
            controls: Vec::new(),
            begins: 0,
            ends: 0,
            visible: true,
            shape: 0,
            paste: false,
            focus: false,
            kitty: false,
            mouse: false,
            alternate: false,
            grapheme: false,
            main: None,
            sgr: String::new(),
            href: String::new(),
            last: String::new(),
            wrap: true,
            deferred_wrap: false,
            synchronized: false,
        })))
    }
}

impl FrameWriter for Mock {
    fn write_control(&mut self, command: &[u8]) -> io::Result<bool> {
        self.0.borrow_mut().controls.push(command.to_vec());
        Ok(true)
    }

    fn write_frame(&mut self, frame: &[u8]) -> io::Result<()> {
        let mut mock = self.0.borrow_mut();
        assert!(frame.starts_with(b"\x1b[?2026h"));
        assert!(frame.ends_with(b"\x1b[?2026l"));
        let start = mock.begins;
        mock.apply(frame);
        assert_eq!(mock.begins, start + 1);
        assert!(!mock.synchronized);
        mock.writes += 1;
        Ok(())
    }
}

impl MockTerminal {
    pub fn line(&self, row: usize) -> String {
        text(&self.grid[row])
    }

    pub fn screen(&self) -> Vec<String> {
        self.grid.iter().map(|row| text(row)).collect()
    }

    pub fn all_text(&self) -> Vec<String> {
        self.scrollback.iter().cloned().chain(self.screen()).collect()
    }

    pub fn styled(&self, col: usize, row: usize) -> &str {
        &self.grid[row][col].attrs
    }

    pub fn href(&self, col: usize, row: usize) -> &str {
        &self.grid[row][col].href
    }

    pub fn continuation(&self, col: usize, row: usize) -> bool {
        self.grid[row][col].continuation
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        for row in &mut self.grid {
            row.resize(cols, MockCell::default());
        }
        let remove = (self.cursor.1 + 1).saturating_sub(rows);
        if remove > 0 {
            for line in self.grid.drain(..remove) {
                if !self.alternate {
                    self.scrollback.push(text(&line));
                }
            }
            self.cursor.1 -= remove;
        }
        self.grid.resize(rows, vec![MockCell::default(); cols]);
        self.cols = cols;
        self.rows = rows;
        self.cursor = (self.cursor.0.min(cols - 1), self.cursor.1.min(rows - 1));
        self.deferred_wrap = false;
    }

    pub fn apply(&mut self, bytes: &[u8]) {
        let mut bytes = bytes;
        while let Some((&first, rest)) = bytes.split_first() {
            match first {
                b'\r' => {
                    self.cursor.0 = 0;
                    self.deferred_wrap = false;
                    bytes = rest;
                }
                b'\n' => {
                    self.advance_row();
                    bytes = rest;
                }
                0x1b => match rest[0] {
                    b'[' => {
                        let end = rest[1..].iter().position(|b| (0x40..=0x7e).contains(b)).unwrap() + 1;
                        let parameters = std::str::from_utf8(&rest[1..end]).unwrap();
                        self.csi(parameters, rest[end]);
                        bytes = &rest[end + 1..];
                    }
                    b']' | b'_' => {
                        let st = rest.windows(2).position(|pair| pair == b"\x1b\\").map(|i| (i, 2));
                        let bell = rest.iter().position(|&byte| byte == 7).map(|i| (i, 1));
                        let (end, len) = st.into_iter().chain(bell).min().expect("terminated string");
                        if let Some(href) = rest[..end].strip_prefix(b"]8;;") {
                            self.href = String::from_utf8(href.to_vec()).unwrap();
                        }
                        bytes = &rest[end + len..];
                    }
                    other => panic!("unexpected escape {other}"),
                },
                _ => {
                    let end = bytes.iter().position(|&byte| byte < 32).unwrap_or(bytes.len());
                    assert!(end > 0, "unknown control byte {first}");
                    for glyph in std::str::from_utf8(&bytes[..end]).unwrap().graphemes(true) {
                        self.put(glyph);
                    }
                    bytes = &bytes[end..];
                }
            }
        }
    }

    fn advance_row(&mut self) {
        self.deferred_wrap = false;
        if self.cursor.1 + 1 == self.rows {
            let line = self.grid.remove(0);
            if !self.alternate {
                self.scrollback.push(text(&line));
            }
            self.grid.push(vec![MockCell::default(); self.cols]);
        } else {
            self.cursor.1 += 1;
        }
    }

    fn put(&mut self, glyph: &str) {
        if self.deferred_wrap {
            self.cursor.0 = 0;
            self.advance_row();
        }
        let width = UnicodeWidthStr::width(glyph).max(1);
        let (x, y) = self.cursor;
        assert!(x + width <= self.cols, "wide grapheme at the terminal margin: {glyph}");
        self.grid[y][x] = MockCell { glyph: glyph.to_owned(), attrs: self.sgr.clone(), href: self.href.clone(), continuation: false };
        if width == 2 {
            self.grid[y][x + 1] = MockCell { continuation: true, ..MockCell::default() };
        }
        self.cursor.0 = (x + width).min(self.cols - 1);
        self.deferred_wrap = self.wrap && x + width == self.cols;
        self.last = glyph.to_owned();
    }

    fn csi(&mut self, params: &str, final_byte: u8) {
        let n: usize = params.trim().parse().unwrap_or(1);
        match final_byte {
            b'A' => self.cursor.1 = self.cursor.1.saturating_sub(n),
            b'B' => self.cursor.1 = (self.cursor.1 + n).min(self.rows - 1),
            b'G' => self.cursor.0 = n.saturating_sub(1).min(self.cols - 1),
            b'H' => {
                let (row, col) = params.split_once(';').unwrap_or(("1", "1"));
                let coordinate = |value: &str, limit: usize| value.parse::<usize>().unwrap_or(1).saturating_sub(1).min(limit - 1);
                self.cursor = (coordinate(col, self.cols), coordinate(row, self.rows));
            }
            b'J' => {
                let (col, row) = self.cursor;
                self.grid[row][col..].fill(MockCell::default());
                for line in &mut self.grid[row + 1..] {
                    line.fill(MockCell::default());
                }
            }
            b'X' => {
                let (col, row) = self.cursor;
                self.grid[row][col..(col + n).min(self.cols)].fill(MockCell::default());
            }
            b'b' => {
                let glyph = self.last.clone();
                for _ in 0..n {
                    self.put(&glyph);
                }
            }
            b'm' if !params.starts_with('>') => {
                if params == "0" {
                    self.sgr.clear();
                } else {
                    self.sgr.push_str(params);
                }
            }
            b'q' => self.shape = n,
            b'u' => self.kitty = params.starts_with('>'),
            b'h' | b'l' => {
                let enabled = final_byte == b'h';
                match params {
                    "?2026" => {
                        if enabled {
                            assert!(!self.synchronized);
                            self.begins += 1;
                        } else {
                            self.ends += usize::from(self.synchronized);
                        }
                        self.synchronized = enabled;
                    }
                    "?25" => self.visible = enabled,
                    "?7" => self.wrap = enabled,
                    "?2004" => self.paste = enabled,
                    "?1004" => self.focus = enabled,
                    "?1006" => self.mouse = enabled,
                    "?2027" => self.grapheme = enabled,
                    "?1049" => {
                        self.alternate = enabled;
                        if enabled {
                            let grid = vec![vec![MockCell::default(); self.cols]; self.rows];
                            self.main = Some((std::mem::replace(&mut self.grid, grid), self.cursor));
                            self.cursor = (0, 0);
                        } else {
                            (self.grid, self.cursor) = self.main.take().unwrap();
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        if matches!(final_byte, b'A' | b'B' | b'G' | b'H' | b'J') {
            self.deferred_wrap = false;
        }
    }
}

fn text(row: &[MockCell]) -> String {
    row.iter()
        .filter(|cell| !cell.continuation)
        .map(|cell| if cell.glyph.is_empty() { " " } else { &cell.glyph })
        .collect::<String>()
        .trim_end()
        .to_owned()
}
