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
        let (width, height) = (screen.columns * 8 + 24, screen.rows * 17 + 42);
        let mut output = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\"><rect width=\"100%\" height=\"100%\" rx=\"8\" fill=\"#202125\"/><path d=\"M0 24H{width}\" stroke=\"#41434a\"/><g font-family=\"monospace\" font-size=\"13\" xml:space=\"preserve\">"
        );
        for row in 0..screen.rows {
            for col in 0..screen.columns {
                let Some(cell) = screen.cell(col, row) else { continue };
                if cell.continuation {
                    continue;
                }
                let x = 12 + col * 8;
                let y = 32 + row * 17;
                let columns = if screen.cell(col + 1, row).is_some_and(|cell| cell.continuation) { 2 } else { 1 };
                let (foreground, background) = if cell.attributes & cell::REVERSE != 0 {
                    (cell.background.or(Some([32, 33, 37])), cell.foreground.or(Some([229, 231, 235])))
                } else {
                    (cell.foreground, cell.background)
                };
                if background.is_some() {
                    let _ = write!(
                        output,
                        "<rect x=\"{x}\" y=\"{y}\" width=\"{}\" height=\"17\" fill=\"{}\"/>",
                        columns * 8,
                        rgb_spec(background)
                    );
                }
                if cell.grapheme == " " || cell.grapheme.is_empty() {
                    continue;
                }
                let weight = if cell.attributes & cell::BOLD != 0 { "bold" } else { "normal" };
                let style = if cell.attributes & cell::ITALIC != 0 { "italic" } else { "normal" };
                let underlined = if cell.attributes & cell::UNDERLINE != 0 { "underline" } else { "none" };
                let _ = write!(
                    output,
                    "<text x=\"{x}\" y=\"{}\" fill=\"{}\" font-weight=\"{weight}\" font-style=\"{style}\" text-decoration=\"{underlined}\">",
                    y + 13,
                    rgb_spec(foreground.or(Some([229, 231, 235])))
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
