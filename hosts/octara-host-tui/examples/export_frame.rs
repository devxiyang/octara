//! Reads a captured terminal cell grid as JSON and writes a standalone SVG.

use octara_host_tui::testing::{ScreenSnapshot, SnapshotCell, SvgExporter};
use std::io::{self, Write};

type CapturedCell = (String, Option<[u8; 3]>, Option<[u8; 3]>, u16, bool);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (columns, rows, cells): (usize, usize, Vec<CapturedCell>) = serde_json::from_reader(io::stdin().lock())?;
    let cells = cells
        .into_iter()
        .map(|(grapheme, foreground, background, attributes, continuation)| SnapshotCell {
            grapheme,
            foreground,
            background,
            attributes,
            continuation,
        })
        .collect();
    let screen = ScreenSnapshot::from_cells(columns, rows, cells)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "cell count differs from frame dimensions"))?;
    io::stdout().lock().write_all(SvgExporter::render_frame(&screen).as_bytes())?;
    Ok(())
}
