use octara_core::model::input::{Button, Key, KeyEvent, Modifiers};

const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";
const MAX_PASTE: usize = 1024 * 1024;
const MAX_OSC: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyPhase {
    Press,
    Repeat,
    Release,
}

#[derive(Debug, PartialEq, Eq)]
pub enum TerminalEvent {
    Key {
        event: KeyEvent,
        phase: KeyPhase,
        text: Option<String>,
    },
    Paste(String),
    Focus(bool),
    Appearance(octara_core::model::theme::ColorScheme),
    PaletteColor {
        foreground: bool,
        rgb: [u16; 3],
    },
    Mouse {
        col: usize,
        row: usize,
        kind: MouseEvent,
        modifiers: Modifiers,
    },
    Interrupt,
    Resize(u16, u16),
    Close,
    #[doc(hidden)]
    Clipboard(String),
    #[doc(hidden)]
    CursorPosition {
        col: usize,
        row: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseEvent {
    Down(Button),
    Up,
    Move,
    Wheel { x: i8, y: i8 },
}

#[derive(Default)]
pub struct InputDecoder {
    bytes: Vec<u8>,
    paste: Option<Vec<u8>>,
    paste_overflow: bool,
    discard_string: bool,
    cursor_pending: bool,
}

impl InputDecoder {
    pub fn feed(&mut self, chunk: &[u8], output: &mut Vec<TerminalEvent>) {
        for part in chunk.chunks(16 * 1024) {
            self.bytes.extend_from_slice(part);
            self.parse(false, output);
        }
    }

    pub fn escape_pending(&self) -> bool {
        self.paste.is_none()
            && !self.discard_string
            && self.bytes.first() == Some(&0x1b)
            && !(self.bytes.len() > 2 && matches!(self.bytes[1], b']' | b'_'))
    }

    pub(crate) fn request_cursor(&mut self) -> bool {
        if self.paste.is_some() || self.discard_string || !self.bytes.is_empty() {
            return false;
        }
        self.cursor_pending = true;
        true
    }

    pub(crate) fn cancel_cursor(&mut self) {
        self.cursor_pending = false;
    }

    /// Resolves ambiguity between a lone Escape key and a VT sequence.
    pub fn expire_escape(&mut self, output: &mut Vec<TerminalEvent>) {
        self.parse(true, output);
    }

    fn parse(&mut self, expire: bool, output: &mut Vec<TerminalEvent>) {
        let mut offset = 0;
        while offset < self.bytes.len() {
            let bytes = &self.bytes[offset..];
            if self.discard_string {
                if let Some((end, len)) = string_end(bytes) {
                    self.discard_string = false;
                    offset += end + len;
                    continue;
                }
                offset += bytes.len() - usize::from(bytes.ends_with(b"\x1b"));
                break;
            }
            if let Some(paste) = &mut self.paste {
                let end = bytes.windows(PASTE_END.len()).position(|window| window == PASTE_END);
                let take = end.unwrap_or_else(|| {
                    let keep = (1..PASTE_END.len()).rev().find(|&size| bytes.ends_with(&PASTE_END[..size])).unwrap_or(0);
                    bytes.len() - keep
                });
                if take > MAX_PASTE - paste.len() {
                    self.paste_overflow = true;
                    paste.clear();
                }
                if !self.paste_overflow {
                    paste.extend_from_slice(&bytes[..take]);
                }
                offset += take;
                if end.is_some() {
                    let paste = self.paste.take().unwrap_or_default();
                    if !std::mem::take(&mut self.paste_overflow) {
                        output.push(TerminalEvent::Paste(String::from_utf8_lossy(&paste).into_owned()));
                    }
                    offset += PASTE_END.len();
                    continue;
                }
                break;
            }
            if bytes.starts_with(PASTE_START) {
                self.paste = Some(Vec::new());
                offset += PASTE_START.len();
                continue;
            }
            if (bytes.starts_with(b"\x1b]") || bytes.starts_with(b"\x1b_")) && bytes.len() > MAX_OSC && string_end(&bytes[2..]).is_none() {
                self.discard_string = true;
                offset += bytes.len() - usize::from(bytes.ends_with(b"\x1b"));
                break;
            }
            let Some((len, event)) = packet(bytes, expire, self.cursor_pending) else { break };
            offset += len;
            if let Some(event) = event {
                if matches!(event, TerminalEvent::CursorPosition { .. }) {
                    self.cursor_pending = false;
                }
                output.push(event);
            }
        }
        self.bytes.drain(..offset);
    }
}

fn packet(bytes: &[u8], expire: bool, cursor_pending: bool) -> Option<(usize, Option<TerminalEvent>)> {
    match bytes[0] {
        0x1b => {
            if bytes.len() == 1 {
                return expire.then(|| (1, Some(key(Key::Escape, Modifiers::empty()))));
            }
            if bytes[1] == 0x1b {
                return Some((1, Some(key(Key::Escape, Modifiers::empty()))));
            }
            if bytes[1] == b'[' {
                if let Some(end) = bytes[2..].iter().position(|byte| (0x40..=0x7e).contains(byte)) {
                    let tail = &bytes[2..=end + 2];
                    return Some((end + 3, csi(tail, cursor_pending)));
                }
                if bytes.len() >= 128 {
                    return Some((bytes.len(), None));
                }
                return expire.then(|| (1, Some(key(Key::Escape, Modifiers::empty()))));
            }
            if bytes[1] == b']' || bytes[1] == b'_' {
                if let Some((end, n)) = string_end(&bytes[2..]) {
                    let event = (end <= MAX_OSC)
                        .then(|| {
                            let payload = &bytes[2..end + 2];
                            if let Some((foreground, rgb)) = crate::protocol::color_reply(payload) {
                                return Some(TerminalEvent::PaletteColor { foreground, rgb });
                            }
                            payload.strip_prefix(b"52;c;").and_then(|data| crate::encoding::decode(data).map(TerminalEvent::Clipboard))
                        })
                        .flatten();
                    return Some((end + n + 2, event));
                }
                if bytes.len() == 2 && expire {
                    return Some((2, Some(key(Key::Char(char::from(bytes[1])), Modifiers::ALT))));
                }
                return None;
            }
            if bytes[1] == b'O' {
                if let Some(&last) = bytes.get(2) {
                    return Some((3, vt_key(last, 0).map(|key_value| key(key_value, Modifiers::empty()))));
                }
                return expire.then(|| (1, Some(key(Key::Escape, Modifiers::empty()))));
            }
            let (len, event) = character(&bytes[1..], Modifiers::ALT)?;
            Some((len + 1, event))
        }
        _ => character(bytes, Modifiers::empty()),
    }
}

fn string_end(bytes: &[u8]) -> Option<(usize, usize)> {
    let st = bytes.windows(2).position(|w| w == b"\x1b\\").map(|i| (i, 2));
    let bell = bytes.iter().position(|&b| b == 7).map(|i| (i, 1));
    st.into_iter().chain(bell).min_by_key(|&(i, _)| i)
}

fn character(bytes: &[u8], modifiers: Modifiers) -> Option<(usize, Option<TerminalEvent>)> {
    let b = bytes[0];
    let event = match b {
        3 if modifiers.is_empty() => TerminalEvent::Interrupt,
        8 | 127 => key(Key::Backspace, modifiers),
        9 => key(Key::Tab, modifiers),
        10 => key(Key::Enter, modifiers | Modifiers::SHIFT),
        13 => key(Key::Enter, modifiers),
        1..=26 => key(Key::Char(char::from(b'a' + b - 1)), modifiers | Modifiers::CTRL),
        0 => key(Key::Space, modifiers | Modifiers::CTRL),
        28 => key(Key::Char('\\'), modifiers | Modifiers::CTRL),
        32 => key(Key::Space, modifiers),
        33..=126 => key(Key::Char(char::from(b)), modifiers),
        0xc2..=0xf4 => {
            let len = if b < 0xe0 {
                2
            } else if b < 0xf0 {
                3
            } else {
                4
            };
            let available = &bytes[..bytes.len().min(len)];
            if available[1..].iter().any(|b| b & 0xc0 != 0x80) {
                return Some((1, None));
            }
            let bytes = bytes.get(..len)?;
            let event = std::str::from_utf8(bytes).ok().and_then(|text| text.chars().next()).map(|ch| key(Key::Char(ch), modifiers));
            return Some((len, event));
        }
        _ => return Some((1, None)),
    };
    Some((1, Some(event)))
}

fn key(k: Key, modifiers: Modifiers) -> TerminalEvent {
    TerminalEvent::Key { event: KeyEvent::new(k, modifiers), phase: KeyPhase::Press, text: None }
}

fn csi(bytes: &[u8], cursor_pending: bool) -> Option<TerminalEvent> {
    let (&last, fields) = bytes.split_last()?;
    let fields = std::str::from_utf8(fields).ok()?;
    if let Some(mouse) = fields.strip_prefix('<') {
        return mouse_event(mouse, last);
    }
    if last == b'n'
        && let Some(scheme) = crate::protocol::scheme_reply(fields)
    {
        return Some(TerminalEvent::Appearance(scheme));
    }
    if fields.starts_with(['?', '>', '=']) {
        return None;
    }
    let mut values = fields.split(';');
    let first = values.next().unwrap_or_default();
    let second = values.next().unwrap_or_default();
    let third = values.next().unwrap_or_default();
    let parse = |s: &str| s.parse::<u32>().ok();
    let mut mod_values = second.split(':');
    let modifier = modifiers(mod_values.next().and_then(parse).unwrap_or(1));
    let phase = match mod_values.next().and_then(parse) {
        Some(2) => KeyPhase::Repeat,
        Some(3) => KeyPhase::Release,
        _ => KeyPhase::Press,
    };
    let phased = |k| {
        let mut event = KeyEvent::new(k, modifier);
        event.repeat = phase == KeyPhase::Repeat;
        TerminalEvent::Key { event, phase, text: None }
    };
    if last == b'u' {
        let mut codes = first.split(':');
        let code = parse(codes.next()?)?;
        let k = kitty_key(code)?;
        if k == Key::Char('c') && modifier == Modifiers::CTRL && phase != KeyPhase::Release {
            return (phase == KeyPhase::Press).then_some(TerminalEvent::Interrupt);
        }
        let text = (!third.is_empty())
            .then(|| {
                third.split(':').filter_map(|part| parse(part).and_then(char::from_u32)).filter(|c| !c.is_control()).collect::<String>()
            })
            .filter(|text| !text.is_empty());
        let mut event = KeyEvent::new(k, modifier);
        if let Some(base) = codes.nth(1).and_then(parse).and_then(char::from_u32) {
            event.code = Some(base);
        }
        event.repeat = phase == KeyPhase::Repeat;
        return Some(TerminalEvent::Key { event, phase, text });
    }
    match (last, fields) {
        (b'I', "") => Some(TerminalEvent::Focus(true)),
        (b'O', "") => Some(TerminalEvent::Focus(false)),
        (b'Z', "") => Some(key(Key::Tab, Modifiers::SHIFT)),
        (b'R', _) if cursor_pending && third.is_empty() => Some(TerminalEvent::CursorPosition {
            row: parse(first)?.checked_sub(1)? as usize,
            col: parse(second)?.checked_sub(1)? as usize,
        }),
        (b'R', _) if first != "1" && !first.is_empty() => None,
        (b'R', _) if !second.is_empty() && !second.split(':').next().and_then(parse).is_some_and(|mask| (1..=16).contains(&mask)) => None,
        (b'~', _) if first == "27" => {
            let k = kitty_key(parse(third)?)?;
            if k == Key::Char('c') && modifier == Modifiers::CTRL { Some(TerminalEvent::Interrupt) } else { Some(phased(k)) }
        }
        _ => vt_key(last, parse(first).unwrap_or(0)).map(phased),
    }
}

fn modifiers(value: u32) -> Modifiers {
    let bits = value.saturating_sub(1);
    let mut result = Modifiers::empty();
    for (flag, bit) in [(Modifiers::SHIFT, 1), (Modifiers::ALT, 2), (Modifiers::CTRL, 4), (Modifiers::META, 8 | 32)] {
        result.set(flag, bits & bit != 0);
    }
    result
}

fn kitty_key(code: u32) -> Option<Key> {
    Some(match code {
        9 => Key::Tab,
        13 => Key::Enter,
        27 => Key::Escape,
        32 => Key::Space,
        8 | 127 => Key::Backspace,
        57349 => Key::Delete,
        57350 => Key::Left,
        57351 => Key::Right,
        57352 => Key::Up,
        57353 => Key::Down,
        57354 => Key::PageUp,
        57355 => Key::PageDown,
        57356 => Key::Home,
        57357 => Key::End,
        57363 => Key::Menu,
        57364..=57398 => Key::F((code - 57363) as u8),
        _ => Key::Char(char::from_u32(code)?),
    })
}

fn vt_key(last: u8, code: u32) -> Option<Key> {
    Some(match last {
        b'A' => Key::Up,
        b'B' => Key::Down,
        b'C' => Key::Right,
        b'D' => Key::Left,
        b'H' => Key::Home,
        b'F' => Key::End,
        b'P'..=b'S' => Key::F(last - b'P' + 1),
        b'~' => match code {
            1 | 7 => Key::Home,
            4 | 8 => Key::End,
            3 => Key::Delete,
            5 => Key::PageUp,
            6 => Key::PageDown,
            11..=15 => Key::F((code - 10) as u8),
            17..=21 => Key::F((code - 11) as u8),
            23..=24 => Key::F((code - 12) as u8),
            _ => return None,
        },
        _ => return None,
    })
}

fn mouse_event(fields: &str, last: u8) -> Option<TerminalEvent> {
    let mut values = fields.split(';').map(str::parse::<usize>);
    let [bits, col, row] = [values.next()?.ok()?, values.next()?.ok()?, values.next()?.ok()?];
    let modifiers = Modifiers::from_bits_retain(
        (if bits & 4 != 0 { Modifiers::SHIFT.bits() } else { 0 })
            | (if bits & 8 != 0 { Modifiers::ALT.bits() } else { 0 })
            | (if bits & 16 != 0 { Modifiers::CTRL.bits() } else { 0 }),
    );
    let kind = if bits & 64 != 0 {
        match bits & 3 {
            0 => MouseEvent::Wheel { x: 0, y: -1 },
            1 => MouseEvent::Wheel { x: 0, y: 1 },
            2 => MouseEvent::Wheel { x: -1, y: 0 },
            _ => MouseEvent::Wheel { x: 1, y: 0 },
        }
    } else if last == b'm' {
        MouseEvent::Up
    } else if bits & 32 != 0 {
        MouseEvent::Move
    } else if last == b'M' {
        MouseEvent::Down(match bits & 3 {
            0 => Button::Primary,
            1 => Button::Middle,
            2 => Button::Secondary,
            _ => return None,
        })
    } else {
        return None;
    };
    Some(TerminalEvent::Mouse { col: col.checked_sub(1)?, row: row.checked_sub(1)?, kind, modifiers })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_followed_by_a_function_key_survives_a_single_input_burst() {
        let mut decoder = InputDecoder::default();
        let mut events = Vec::new();
        decoder.feed(b"\x1b\x1b[24~", &mut events);
        assert_eq!(events, [key(Key::Escape, Modifiers::empty()), key(Key::F(12), Modifiers::empty())]);
    }
}
