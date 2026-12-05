use octara::prelude::*;

pub(super) fn encode(event: &KeyEvent, application_cursor: bool) -> Option<Vec<u8>> {
    use Key::*;
    let mut output = Vec::with_capacity(12);
    let modifiers = event.modifiers;
    let key = event.key;
    if modifiers.contains(Modifiers::META) {
        return None;
    }
    if modifiers.contains(Modifiers::ALT) {
        output.push(0x1b);
    }
    match key {
        Char(c) if modifiers.contains(Modifiers::CTRL) && c.is_ascii() => {
            let code = c.to_ascii_uppercase() as u8;
            if !(b'@'..=b'_').contains(&code) {
                return None;
            }
            output.push(code & 31);
        }
        Char(c) if !c.is_control() => {
            output.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        }
        Space => output.push(if modifiers.contains(Modifiers::CTRL) { 0 } else { b' ' }),
        Tab if modifiers.contains(Modifiers::SHIFT) => output.extend_from_slice(b"\x1b[Z"),
        Tab => output.push(b'\t'),
        Enter => output.push(b'\r'),
        Backspace => output.push(0x7f),
        Escape => output.push(0x1b),
        Delete => output.extend_from_slice(b"\x1b[3~"),
        PageUp => output.extend_from_slice(b"\x1b[5~"),
        PageDown => output.extend_from_slice(b"\x1b[6~"),
        F(n @ 1..=4) => output.extend_from_slice(&[0x1b, b'O', b'P' + n - 1]),
        F(n @ 5..=12) => {
            let code = [15, 17, 18, 19, 20, 21, 23, 24][usize::from(n - 5)];
            output.extend_from_slice(format!("\x1b[{code}~").as_bytes());
        }
        Up | Down | Right | Left | Home | End => {
            let letter = match key {
                Up => b'A',
                Down => b'B',
                Right => b'C',
                Left => b'D',
                Home => b'H',
                _ => b'F',
            };
            output.extend_from_slice(&[0x1b, if application_cursor { b'O' } else { b'[' }, letter]);
        }
        _ => return None,
    }
    Some(output)
}
