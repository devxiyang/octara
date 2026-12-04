use std::io::Write;
use windows_sys::Win32::System::Console::*;

#[derive(Default)]
pub(super) struct Input {
    high_surrogate: Option<u16>,
    buttons: u32,
    pub bytes: Vec<u8>,
}

impl Input {
    pub fn record(&mut self, record: INPUT_RECORD) {
        // EventType selects the corresponding initialized union member.
        unsafe {
            match u32::from(record.EventType) {
                KEY_EVENT => self.key(record.Event.KeyEvent),
                FOCUS_EVENT => self.bytes.extend_from_slice(if record.Event.FocusEvent.bSetFocus != 0 { b"\x1b[I" } else { b"\x1b[O" }),
                MOUSE_EVENT => self.mouse(record.Event.MouseEvent),
                _ => {}
            }
        }
    }

    fn key(&mut self, key: KEY_EVENT_RECORD) {
        if key.bKeyDown == 0 {
            return;
        }
        // Virtual terminal transport records can carry one literal UTF-16 code unit.
        let unit = unsafe { key.uChar.UnicodeChar };
        let repeat = usize::from(key.wRepeatCount.max(1));
        let modifiers = 1 + modifiers(key.dwControlKeyState);
        if unit != 0 {
            if (0xd800..=0xdbff).contains(&unit) {
                if self.high_surrogate.replace(unit).is_some() {
                    self.bytes.extend_from_slice("�".as_bytes());
                }
                return;
            }
            let high = self.high_surrogate.take();
            let input = [high.unwrap_or(unit), unit];
            let units = if high.is_some() { &input[..] } else { &input[..1] };
            for ch in char::decode_utf16(units.iter().copied()).map(|ch| ch.unwrap_or('�')) {
                for _ in 0..repeat {
                    let special = matches!(unit, 8 | 9 | 13 | 27);
                    let modified = modifiers != 1 && key.wVirtualKeyCode != 0;
                    if modified && (special || (unit >= 32 && modifiers != 2)) {
                        let _ = write!(self.bytes, "\x1b[{};{}u", ch as u32, modifiers);
                    } else {
                        self.bytes.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                    }
                }
            }
            return;
        }

        let key = match key.wVirtualKeyCode {
            0x08 => 127,
            0x09 => 9,
            0x0d => 13,
            0x1b => 27,
            0x21 => 57354,
            0x22 => 57355,
            0x23 => 57357,
            0x24 => 57356,
            0x25 => 57350,
            0x26 => 57352,
            0x27 => 57351,
            0x28 => 57353,
            0x2e => 57349,
            vk @ 0x70..=0x87 => 57364 + vk - 0x70,
            _ => return,
        };
        for _ in 0..repeat {
            let _ = write!(self.bytes, "\x1b[{key};{modifiers}u");
        }
    }

    fn mouse(&mut self, mouse: MOUSE_EVENT_RECORD) {
        let x = i32::from(mouse.dwMousePosition.X) + 1;
        let y = i32::from(mouse.dwMousePosition.Y) + 1;
        let modifier = modifiers(mouse.dwControlKeyState);
        let modifier = modifier << 2;
        let button = |flags: u32| match flags & 7 {
            flags if flags & FROM_LEFT_1ST_BUTTON_PRESSED != 0 => 0,
            flags if flags & RIGHTMOST_BUTTON_PRESSED != 0 => 2,
            flags if flags & FROM_LEFT_2ND_BUTTON_PRESSED != 0 => 1,
            _ => 3,
        };
        let state = mouse.dwButtonState & 0xffff;
        if mouse.dwEventFlags == MOUSE_WHEELED || mouse.dwEventFlags == MOUSE_HWHEELED {
            let negative = ((mouse.dwButtonState >> 16) as i16) < 0;
            let direction = if mouse.dwEventFlags == MOUSE_HWHEELED { 2 + u32::from(!negative) } else { u32::from(negative) };
            let _ = write!(self.bytes, "\x1b[<{};{x};{y}M", 64 + direction + modifier);
        } else if mouse.dwEventFlags == MOUSE_MOVED {
            let _ = write!(self.bytes, "\x1b[<{};{x};{y}M", 32 + button(state) + modifier);
        } else if state != self.buttons {
            let pressed = state & !self.buttons;
            let released = self.buttons & !state;
            if released != 0 {
                let _ = write!(self.bytes, "\x1b[<{};{x};{y}m", button(released) + modifier);
            }
            if pressed != 0 {
                let _ = write!(self.bytes, "\x1b[<{};{x};{y}M", button(pressed) + modifier);
            }
        }
        self.buttons = state;
    }
}

fn modifiers(state: u32) -> u32 {
    u32::from(state & SHIFT_PRESSED != 0)
        | (u32::from(state & (LEFT_ALT_PRESSED | RIGHT_ALT_PRESSED) != 0) << 1)
        | (u32::from(state & (LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED) != 0) << 2)
}
