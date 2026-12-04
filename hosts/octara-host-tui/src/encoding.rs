const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(crate) fn encode(data: &[u8], out: &mut Vec<u8>) {
    for chunk in data.chunks(3) {
        let a = chunk[0];
        let b = chunk.get(1).copied().unwrap_or(0);
        let c = chunk.get(2).copied().unwrap_or(0);
        out.push(ALPHABET[usize::from(a >> 2)]);
        out.push(ALPHABET[usize::from((a & 3) << 4 | b >> 4)]);
        out.push(if chunk.len() >= 2 { ALPHABET[usize::from((b & 15) << 2 | c >> 6)] } else { b'=' });
        out.push(if chunk.len() == 3 { ALPHABET[usize::from(c & 63)] } else { b'=' });
    }
}

pub(crate) fn decode(data: &[u8]) -> Option<String> {
    let mut bytes = Vec::with_capacity(data.len() / 4 * 3);
    let mut accumulator = 0_u32;
    let mut bits = 0;
    for &byte in data {
        if byte == b'=' {
            break;
        }
        let digit = ALPHABET.iter().position(|&candidate| candidate == byte)?;
        accumulator = (accumulator << 6) | digit as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((accumulator >> bits) as u8);
        }
    }
    String::from_utf8(bytes).ok()
}
