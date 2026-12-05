use crate::protocol;
use crate::{Capabilities, ColorTier};

pub(super) const QUERY: &[u8] = b"\x1b[?2026$p\x1b[?2027$p\x1b[?2031$p\x1b[?u\x1b[6n";
#[cfg(feature = "inline-images")]
pub(super) const GRAPHICS_QUERY: &[u8] = b"\x1b_Gi=4294967295,a=q,t=d,f=24,s=1,v=1;AAAA\x1b\\";
pub(super) const DA: &[u8] = b"\x1b[c";

#[derive(Default)]
pub(super) struct Probe {
    pub capabilities: Capabilities,
    pub cursor_row: Option<usize>,
    pub mode_2027_enabled: bool,
    pub mode_2031_enabled: bool,
    pub complete: bool,
    buffered: Vec<u8>,
    input: Vec<u8>,
}

impl Probe {
    pub(super) fn new() -> Self {
        let term = std::env::var("TERM").unwrap_or_default();
        let true_color = std::env::var("COLORTERM").is_ok_and(|value| value == "truecolor" || value == "24bit")
            || ["kitty", "ghostty", "wezterm", "foot", "direct"].iter().any(|name| term.contains(name));
        let color = if std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty()) {
            ColorTier::NoColor
        } else if true_color {
            ColorTier::TrueColor
        } else if term.is_empty() || term.contains("256color") {
            ColorTier::Ansi256
        } else {
            ColorTier::Ansi16
        };
        let program = std::env::var("TERM_PROGRAM").unwrap_or_default().to_ascii_lowercase();
        let matches = |names: &[&str]| names.iter().any(|name| term.contains(name) || program.contains(name));
        Self {
            capabilities: Capabilities {
                color,
                repeat: true_color,
                styled_underlines: matches(&["kitty", "ghostty", "wezterm", "foot", "iterm", "alacritty"]),
                pointer_shapes: matches(&["kitty", "ghostty", "foot", "iterm"]),
                ..Capabilities::default()
            },
            ..Self::default()
        }
    }

    pub(super) fn parse(&mut self, chunk: &[u8]) {
        self.buffered.extend_from_slice(chunk);
        let mut offset = 0;
        while offset < self.buffered.len() {
            let bytes = &self.buffered[offset..];
            if bytes.len() >= 2 && bytes[0] == 0x1b {
                let type_byte = bytes[1];
                let len = match type_byte {
                    b'[' => bytes[2..].iter().position(|byte| (0x40..=0x7e).contains(byte)).map(|i| i + 3),
                    b']' | b'_' => {
                        let st = bytes.windows(2).skip(2).position(|pair| pair == b"\x1b\\").map(|i| i + 4);
                        let bel = bytes[2..].iter().position(|&byte| byte == 7).map(|i| i + 3);
                        st.into_iter().chain(bel).min()
                    }
                    _ => Some(2),
                };
                let Some(len) = len else { break };
                let packet = self.buffered[offset..offset + len].to_vec();
                if !self.response(&packet) {
                    self.input.extend_from_slice(&packet);
                }
                offset += len;
            } else if bytes == b"\x1b" {
                break;
            } else {
                self.input.push(bytes[0]);
                offset += 1;
            }
        }
        self.buffered.drain(..offset);
    }

    fn response(&mut self, bytes: &[u8]) -> bool {
        let Ok(packet) = std::str::from_utf8(bytes) else { return false };
        if let Some(reply) = packet.strip_prefix("\x1b[?") {
            if let Some(value) = reply.strip_suffix("$y") {
                if let Some((mode, status)) = value.split_once(';') {
                    let known = matches!(status, "1" | "2" | "3");
                    match mode {
                        "2026" => self.capabilities.synchronized = known,
                        "2027" => {
                            self.capabilities.grapheme_clusters = known;
                            self.mode_2027_enabled = matches!(status, "1" | "3");
                        }
                        "2031" => self.mode_2031_enabled = matches!(status, "1" | "3"),
                        _ => return false,
                    }
                    return true;
                }
            } else if let Some(scheme) =
                packet.strip_prefix("\x1b[").and_then(|packet| packet.strip_suffix('n')).and_then(protocol::scheme_reply)
            {
                self.capabilities.reported_scheme = Some(scheme);
                return true;
            } else if reply.ends_with('u') {
                self.capabilities.kitty_keyboard = true;
                return true;
            } else if reply.ends_with('c') {
                self.complete = true;
                return true;
            }
        }
        if let Some((foreground, rgb)) = packet
            .strip_prefix("\x1b]")
            .and_then(|packet| packet.strip_suffix("\x1b\\").or_else(|| packet.strip_suffix('\x07')))
            .and_then(|packet| protocol::color_reply(packet.as_bytes()))
        {
            if foreground {
                self.capabilities.foreground = Some(protocol::color(rgb));
            } else {
                self.capabilities.background = Some(protocol::color(rgb));
            }
            return true;
        }
        if self.cursor_row.is_none()
            && !self.complete
            && let Some((row, col)) =
                packet.strip_prefix("\x1b[").and_then(|packet| packet.strip_suffix('R')).and_then(|p| p.split_once(';'))
            && let (Ok(row), Ok(col)) = (row.parse::<usize>(), col.parse::<usize>())
            && row > 0
            && col > 0
        {
            self.cursor_row = row.checked_sub(1);
            return true;
        }
        #[cfg(feature = "inline-images")]
        if let Some(reply) = packet.strip_prefix("\x1b_Gi=4294967295;") {
            self.capabilities.kitty_graphics = reply.starts_with("OK");
            return true;
        }
        false
    }

    pub(super) fn into_input(mut self) -> Vec<u8> {
        self.input.append(&mut self.buffered);
        self.input
    }
}
