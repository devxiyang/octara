use octara::tui::{TuiPalette, TuiPointer};
use octara_core::model::theme::{Color, ColorScheme};
use std::path::Path;

pub(crate) const PALETTE_QUERY: &[u8] = b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\";
pub(crate) const SCHEME_QUERY: &[u8] = b"\x1b[?996n";

pub(crate) fn scheme_reply(fields: &str) -> Option<ColorScheme> {
    match fields {
        "?997;1" => Some(ColorScheme::Dark),
        "?997;2" => Some(ColorScheme::Light),
        _ => None,
    }
}

pub(crate) fn color_reply(payload: &[u8]) -> Option<(bool, [u16; 3])> {
    let payload = std::str::from_utf8(payload).ok()?;
    let (kind, rgb) = payload.split_once(";rgb:")?;
    let foreground = match kind {
        "10" => true,
        "11" => false,
        _ => return None,
    };
    let mut parts = rgb.split('/');
    let mut color = [0; 3];
    for component in &mut color {
        let hex = parts.next()?;
        if !(1..=4).contains(&hex.len()) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let value = u32::from(u16::from_str_radix(hex, 16).ok()?);
        *component = (value * 65535 / ((1_u32 << (4 * hex.len())) - 1)) as u16;
    }
    parts.next().is_none().then_some((foreground, color))
}

pub(crate) fn color(rgb: [u16; 3]) -> Color {
    let [r, g, b] = rgb.map(|value| f32::from(value) / 65535.0);
    Color::new([r, g, b, 1.0])
}

pub(crate) fn put_color(palette: &mut TuiPalette, foreground: bool, rgb: [u16; 3]) {
    if foreground {
        palette.foreground = Some(color(rgb));
    } else {
        palette.background = Some(color(rgb));
    }
}

pub(crate) fn pointer(p: TuiPointer) -> &'static [u8] {
    match p {
        TuiPointer::Default => b"\x1b]22;default\x1b\\",
        TuiPointer::Text => b"\x1b]22;text\x1b\\",
        TuiPointer::HorizontalResize => b"\x1b]22;ew-resize\x1b\\",
        TuiPointer::VerticalResize => b"\x1b]22;ns-resize\x1b\\",
        TuiPointer::Link => b"\x1b]22;pointer\x1b\\",
    }
}

pub(crate) fn directory(path: &Path) -> Option<Vec<u8>> {
    if !path.is_absolute() {
        return None;
    }
    #[cfg(windows)]
    let normalized = path.to_str()?.replace('\\', "/");
    #[cfg(windows)]
    let bytes = normalized.as_bytes();
    #[cfg(not(windows))]
    let bytes = path.as_os_str().as_encoded_bytes();
    let mut output = b"\x1b]7;file://localhost".to_vec();
    if bytes.first() != Some(&b'/') {
        output.push(b'/');
    }
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
            output.push(byte);
        } else {
            const HEX: &[u8] = b"0123456789ABCDEF";
            output.extend_from_slice(&[b'%', HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 15)]]);
        }
    }
    output.extend_from_slice(b"\x1b\\");
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_accepts_legacy_component_widths_and_exact_framing() {
        assert_eq!(color_reply(b"10;rgb:f/80/0000"), Some((true, [65535, 32896, 0])));
        assert_eq!(color_reply(b"11;rgb:ff/ff/ff/ff"), None);
        assert_eq!(color_reply(b"11;rgb:f/1+/0"), None);
    }

    #[cfg(unix)]
    #[test]
    fn directory_encodes_control_bytes_and_uri_delimiters() {
        assert_eq!(directory(Path::new("/a b#%\x1b]")).unwrap(), b"\x1b]7;file://localhost/a%20b%23%25%1B%5D\x1b\\");
        assert!(directory(Path::new("relative")).is_none());
    }
}
