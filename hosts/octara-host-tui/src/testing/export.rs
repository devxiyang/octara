mod glyph;

use super::{ScreenSnapshot, snapshot::rgb_spec};
use crate::cell;
use std::{fmt::Write as _, time::Duration};

/// An asciicast v2 stream with caller-provided timestamps.
pub struct AsciinemaRecorder {
    body: String,
    last: Duration,
}

impl AsciinemaRecorder {
    pub fn new(columns: u16, rows: u16) -> Self {
        Self { body: format!("{{\"version\":2,\"width\":{columns},\"height\":{rows}}}\n"), last: Duration::ZERO }
    }

    pub fn output(&mut self, at: Duration, bytes: &str) {
        self.event(at, 'o', bytes);
    }

    pub fn resize(&mut self, at: Duration, columns: u16, rows: u16) {
        self.event(at, 'r', &format!("{columns}x{rows}"));
    }

    fn event(&mut self, at: Duration, kind: char, value: &str) {
        self.last = self.last.max(at);
        let _ = write!(self.body, "[{:.6},\"{kind}\",\"", self.last.as_secs_f64());
        for ch in value.chars() {
            match ch {
                '"' => self.body.push_str("\\\""),
                '\\' => self.body.push_str("\\\\"),
                c if c <= '\u{1f}' => {
                    let _ = write!(self.body, "\\u{:04x}", u32::from(c));
                }
                c => self.body.push(c),
            }
        }
        self.body.push_str("\"]\n");
    }

    pub fn as_str(&self) -> &str {
        &self.body
    }
}

/// Renders a frame to a self-contained monospace SVG.
pub struct SvgExporter;

impl SvgExporter {
    pub fn render(screen: &ScreenSnapshot) -> String {
        Self::render_grid(screen, 8, 17, 32, true)
    }

    /// Renders the cells without the outer window chrome.
    pub fn render_frame(screen: &ScreenSnapshot) -> String {
        Self::render_grid(screen, 9, 19, 12, false)
    }

    fn render_grid(screen: &ScreenSnapshot, cell_width: usize, cell_height: usize, top: usize, chrome: bool) -> String {
        let (width, height) = (screen.columns * cell_width + 24, screen.rows * cell_height + top + if chrome { 10 } else { 12 });
        let background = if chrome { "#202125" } else { "#16171a" };
        let mut output = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}"><rect width="{width}" height="{height}" fill="{background}"/>"#
        );
        if chrome {
            let _ = write!(output, r##"<path d="M0 24H{width}" stroke="#41434a"/>"##);
        }
        let font_size = if chrome { 13 } else { 14 };
        let _ = write!(output, r#"<g font-family="Menlo, Hiragino Sans GB, monospace" font-size="{font_size}" xml:space="preserve">"#);
        for row in 0..screen.rows {
            for col in 0..screen.columns {
                let Some(cell) = screen.cell(col, row) else { continue };
                if cell.continuation {
                    continue;
                }
                let x = 12 + col * cell_width;
                let y = top + row * cell_height;
                let columns = if screen.cell(col + 1, row).is_some_and(|cell| cell.continuation) { 2 } else { 1 };
                let (foreground, background) = if cell.attributes & cell::REVERSE != 0 {
                    (cell.background.or(Some([32, 33, 37])), cell.foreground.or(Some([229, 231, 235])))
                } else {
                    (cell.foreground, cell.background)
                };
                if background.is_some() {
                    let _ = write!(
                        output,
                        "<rect x=\"{x}\" y=\"{y}\" width=\"{}\" height=\"{cell_height}\" fill=\"{}\"/>",
                        columns * cell_width,
                        rgb_spec(background)
                    );
                }
                if cell.grapheme == " " || cell.grapheme.is_empty() {
                    continue;
                }
                let mut foreground = foreground.unwrap_or([229, 231, 235]);
                if cell.attributes & cell::DIM != 0 {
                    let background = background.unwrap_or(if chrome { [32, 33, 37] } else { [22, 23, 26] });
                    foreground = std::array::from_fn(|i| (0.64 * f32::from(foreground[i]) + 0.36 * f32::from(background[i])).round() as u8);
                }
                let foreground = rgb_spec(Some(foreground));
                if glyph::draw(&mut output, &cell.grapheme, x, y, cell_width, cell_height, &foreground) {
                    continue;
                }
                let weight = if cell.attributes & cell::BOLD != 0 { "bold" } else { "normal" };
                let style = if cell.attributes & cell::ITALIC != 0 { "italic" } else { "normal" };
                let underlined = if cell.attributes & cell::UNDERLINE != 0 { "underline" } else { "none" };
                let _ = write!(
                    output,
                    "<text x=\"{x}\" y=\"{}\" fill=\"{}\" font-weight=\"{weight}\" font-style=\"{style}\" text-decoration=\"{underlined}\">",
                    y + font_size,
                    foreground
                );
                for ch in cell.grapheme.chars() {
                    match ch {
                        '&' => output.push_str("&amp;"),
                        '<' => output.push_str("&lt;"),
                        '>' => output.push_str("&gt;"),
                        c if !c.is_control() && c != '\u{fffe}' && c != '\u{ffff}' => output.push(c),
                        _ => {}
                    }
                }
                output.push_str("</text>");
            }
        }
        output.push_str("</g></svg>");
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::SnapshotCell;

    #[test]
    fn adjacent_lines_reach_cell_edges_without_font_metrics() {
        let cells = ["│", "▀", "│", "▎", "╰", "─"]
            .into_iter()
            .map(|grapheme| SnapshotCell {
                grapheme: grapheme.to_owned(),
                foreground: Some([200, 205, 210]),
                background: Some([30, 31, 34]),
                attributes: 0,
                continuation: false,
            })
            .collect();
        let frame = ScreenSnapshot::from_cells(2, 3, cells).unwrap();
        let svg = SvgExporter::render_frame(&frame);
        for row in [12, 31] {
            assert!(svg.contains(&format!("translate(12 {row})\" fill=\"#c8cdd2\"><rect x=\"4\" y=\"0\" width=\"1\" height=\"19\"")));
        }
        assert!(svg.contains(r#"width="9" height="9.5""#));
        assert!(svg.contains(r#"width="2.25" height="19""#));
        assert!(svg.contains(r#"<path d="M4.5 0V6.5Q4.5 9.5 7.5 9.5H9""#));
        assert!(svg.contains(r#"width="9" height="1""#));
        assert!(!svg.contains("<text "));
    }
}
