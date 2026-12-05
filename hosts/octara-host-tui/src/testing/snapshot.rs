use crate::cell::{self, CONTINUATION, Grid};
use std::{fmt::Write as _, io, path::Path};

/// A retained cell with its grapheme, colors, and display attributes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotCell {
    pub grapheme: String,
    pub foreground: Option<[u8; 3]>,
    pub background: Option<[u8; 3]>,
    pub attributes: u16,
    pub continuation: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenSnapshot {
    pub columns: usize,
    pub rows: usize,
    cells: Vec<SnapshotCell>,
}

impl ScreenSnapshot {
    /// Builds a snapshot from row-major cells captured by a terminal frontend.
    pub fn from_cells(columns: usize, rows: usize, cells: Vec<SnapshotCell>) -> Option<Self> {
        (columns.checked_mul(rows) == Some(cells.len())).then_some(Self { columns, rows, cells })
    }

    pub(crate) fn from_grid(grid: &Grid) -> Self {
        let color = |packed| (packed != 0).then(|| cell::channels(packed));
        let cells = (0..grid.rows)
            .flat_map(|row| grid.row(row))
            .map(|cell| SnapshotCell {
                grapheme: grid
                    .graphemes
                    .get(cell.grapheme)
                    .map(str::to_owned)
                    .or_else(|| char::from_u32(cell.grapheme).filter(|&ch| ch != '\0').map(|ch| ch.to_string()))
                    .unwrap_or_default(),
                foreground: color(cell.fg),
                background: color(cell.bg),
                attributes: cell.attrs & cell::STYLE_MASK,
                continuation: cell.attrs & CONTINUATION != 0,
            })
            .collect();
        Self { columns: grid.cols, rows: grid.rows, cells }
    }

    pub fn cell(&self, column: usize, row: usize) -> Option<&SnapshotCell> {
        if column >= self.columns || row >= self.rows {
            return None;
        }
        self.cells.get(row * self.columns + column)
    }

    pub fn plain_text(&self) -> String {
        if self.columns == 0 {
            return String::new();
        }
        self.cells
            .chunks(self.columns)
            .map(|row| {
                let line = row.iter().filter(|cell| !cell.continuation).map(|cell| cell.grapheme.as_str()).collect::<String>();
                line.trim_end_matches(' ').to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Stable plain text followed by the non-default style runs.
    pub fn golden_text(&self) -> String {
        let mut output = format!("{}×{}\n{}\n-- styles --\n", self.columns, self.rows, self.plain_text());
        if self.columns == 0 {
            return output;
        }
        for (row, cells) in self.cells.chunks(self.columns).enumerate() {
            let mut column = 0;
            for run in cells.chunk_by(|a, b| (a.foreground, a.background, a.attributes) == (b.foreground, b.background, b.attributes)) {
                let (fg, bg, attrs) = (run[0].foreground, run[0].background, run[0].attributes);
                if fg.is_some() || bg.is_some() || attrs != 0 {
                    let _ =
                        writeln!(output, "{row}:{column}..{} fg={} bg={} attrs={attrs:x}", column + run.len(), rgb_spec(fg), rgb_spec(bg));
                }
                column += run.len();
            }
        }
        output
    }

    pub fn assert_golden(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let path = path.as_ref();
        let actual = self.golden_text();
        if std::env::var_os("UPDATE_SNAPSHOTS").as_deref() == Some(std::ffi::OsStr::new("1")) {
            return std::fs::write(path, actual);
        }
        let expected = std::fs::read_to_string(path)?;
        if expected == actual {
            return Ok(());
        }
        let line = expected.lines().zip(actual.lines()).take_while(|(a, b)| a == b).count() + 1;
        Err(io::Error::other(format!(
            "{} at line {line}\n- {}\n+ {}",
            path.display(),
            expected.lines().nth(line - 1).unwrap_or("<end>"),
            actual.lines().nth(line - 1).unwrap_or("<end>")
        )))
    }
}

pub(super) fn rgb_spec(rgb: Option<[u8; 3]>) -> String {
    rgb.map_or_else(|| "-".into(), |[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}"))
}
