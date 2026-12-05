//! Bounded OSC 7501 observer for embedded PTYs.
//! Wire format: <https://www.superlogical.com/rex/docs/build/program-status>.

use octara::tui::{BlockedReason, ProgramStatus};

pub(super) const REPLY: &[u8] = b"\x1b]7501;?\x1b\\";
const MAX_SEQUENCE: usize = 4096;
const MAX_RECORDS: usize = 256;

#[derive(Default)]
pub(super) struct ProgramStatuses {
    framing: Framing,
    osc: Vec<u8>,
    // Oldest update first. The pane's signal projects the latest record.
    records: Vec<(Box<[u8]>, ProgramStatus)>,
}

#[derive(Clone, Copy, Default)]
enum Framing {
    #[default]
    Ground,
    Escape,
    Osc,
    OscEscape,
    String,
    StringEscape,
}

impl ProgramStatuses {
    pub(super) fn current(&self) -> ProgramStatus {
        self.records.last().map_or(ProgramStatus::Idle, |(_, status)| *status)
    }

    pub(super) fn foreground_ended(&mut self) {
        self.records.retain(|(_, status)| !matches!(status, ProgramStatus::Working | ProgramStatus::Blocked(_)));
    }

    // vt100's OSC callback fires on a bare ESC or cancellation byte, before
    // we can verify ST. Observe the original bytes across reads for exact framing.
    pub(super) fn observe(&mut self, bytes: &[u8], mut reply: impl FnMut()) {
        use Framing::*;
        for &byte in bytes {
            self.framing = match (self.framing, byte) {
                (Osc, 7) | (OscEscape, b'\\') => {
                    let terminator_len = if byte == 7 { 1 } else { 2 };
                    if self.osc.len() + 2 + terminator_len <= MAX_SEQUENCE && self.apply_osc() {
                        reply();
                    }
                    Ground
                }
                (Osc, 0x18 | 0x1a) | (String | StringEscape, 0x18 | 0x1a) => Ground,
                (Osc, 0x1b) => OscEscape,
                (Osc, _) => {
                    // One extra byte marks overflow for either terminator.
                    if self.osc.len() < MAX_SEQUENCE - 2 {
                        self.osc.push(byte);
                    }
                    Osc
                }
                (String, 0x1b) => StringEscape,
                (StringEscape, b'\\') => Ground,
                (String | StringEscape, _) => String,
                (Escape | OscEscape, b']') => {
                    self.osc.clear();
                    Osc
                }
                (Escape | OscEscape, b'P' | b'X' | b'^' | b'_') => String,
                (Escape | OscEscape, b'c') => {
                    self.records.clear();
                    Ground
                }
                (Escape, 0x00..=0x17 | 0x19 | 0x1c..=0x1f | 0x7f) | (_, 0x1b) => Escape,
                _ => Ground,
            };
        }
    }

    fn apply_osc(&mut self) -> bool {
        if self.osc == b"133;A" || self.osc.starts_with(b"133;A;") {
            self.foreground_ended();
        }
        let Some(body) = self.osc.strip_prefix(b"7501;") else { return false };
        if body == b"?" {
            return true;
        }
        let Some(report) = Report::parse(body) else { return false };
        if let Some(status) = report.status {
            let existing = self.records.iter().position(|(id, _)| **id == *report.id);
            let id = if let Some(index) = existing {
                self.records.remove(index).0
            } else {
                if self.records.len() == MAX_RECORDS {
                    self.records.remove(0);
                }
                report.id.into()
            };
            self.records.push((id, status));
        } else {
            self.records.retain(|(id, _)| {
                !report.id.is_empty() && **id != *report.id && !id.strip_prefix(report.id).is_some_and(|suffix| suffix.starts_with(b"/"))
            });
        }
        false
    }
}

struct Report<'a> {
    id: &'a [u8],
    status: Option<ProgramStatus>,
}

impl<'a> Report<'a> {
    fn parse(body: &'a [u8]) -> Option<Self> {
        let mut id = None;
        let mut state = None;
        let mut kind = BlockedReason::Unspecified;
        for pair in body.split(|&byte| byte == b':') {
            let Some(separator) = pair.iter().position(|&byte| byte == b'=') else { continue };
            let key = pair[..separator].trim_ascii();
            let value = pair[separator + 1..].trim_ascii();
            if key.len() > 16 {
                return None;
            }
            if !value.iter().all(|&b| b.is_ascii_alphanumeric() || b"_.,+/=-".contains(&b)) {
                if key == b"id" {
                    return None;
                }
                continue;
            }
            match key {
                b"state" => state = Some(value),
                b"id" if value.len() <= 128 => id = Some(value),
                b"id" => return None,
                b"kind" => {
                    kind = match value {
                        b"permission" => BlockedReason::Permission,
                        b"question" => BlockedReason::Question,
                        b"auth" => BlockedReason::Auth,
                        _ => BlockedReason::Unspecified,
                    };
                }
                b"msg" if value.len() > 2732 || !valid_text(value, 2048) => return None,
                b"title" if value.len() > 256 || !valid_text(value, 192) => return None,
                b"app" if value.len() > 32 => return None,
                _ => {}
            }
        }
        if let Some(id) = id {
            let mut segments = id.split(|&byte| byte == b'/');
            if !segments.by_ref().take(8).all(valid_segment) || segments.next().is_some() {
                return None;
            }
        }
        let status = match state? {
            b"idle" => Some(ProgramStatus::Idle),
            b"working" => Some(ProgramStatus::Working),
            b"done" => Some(ProgramStatus::Done),
            b"blocked" => Some(ProgramStatus::Blocked(kind)),
            b"error" => Some(ProgramStatus::Error),
            b"clear" => None,
            _ => return None,
        };
        Some(Self { id: id.unwrap_or_default(), status })
    }
}

fn valid_segment(segment: &[u8]) -> bool {
    (1..=32).contains(&segment.len()) && segment.iter().all(|&b| b.is_ascii_alphanumeric() || b"_.+-".contains(&b))
}

fn valid_text(input: &[u8], max_decoded: usize) -> bool {
    let data = input.strip_suffix(b"==").or_else(|| input.strip_suffix(b"=")).unwrap_or(input);
    let padding = input.len() - data.len();
    let decoded_len = data.len() * 3 / 4;
    if decoded_len > max_decoded || !matches!((data.len() % 4, padding), (0 | 2 | 3, 0) | (2, 2) | (3, 1)) {
        return false;
    }
    let mut decoded = Vec::with_capacity(decoded_len);
    let mut accumulator = 0_u16;
    let mut bits = 0;
    for &byte in data {
        let digit = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return false,
        };
        accumulator = (accumulator << 6) | u16::from(digit);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            decoded.push((accumulator >> bits) as u8);
        }
    }
    accumulator & ((1 << bits) - 1) == 0 && std::str::from_utf8(&decoded).is_ok_and(|text| !text.chars().any(char::is_control))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(statuses: &mut ProgramStatuses, bytes: &[u8]) {
        statuses.observe(bytes, || panic!("unexpected probe"));
    }

    #[test]
    fn split_and_canceled_frames_only_apply_on_valid_terminators() {
        let mut statuses = ProgramStatuses::default();
        for message in [
            b"\x1b]7501;state=working\x18".as_slice(),
            b"\x1b]7501;state=working\x1b[0m",
            b"\x1b]2;7501;state=working\x07",
            b"\x1bPtmux;\x1b\x1b]7501;state=working\x07\x1b\\",
        ] {
            output(&mut statuses, message);
            assert_eq!(statuses.current(), ProgramStatus::Idle);
        }

        let blocked = b"\x1b]7501;missing-equals:state=error: state = blocked :kind=auth:kind=permission:msg=QXBwbHk/\x1b\\";
        for &byte in &blocked[..blocked.len() - 1] {
            output(&mut statuses, &[byte]);
            assert_eq!(statuses.current(), ProgramStatus::Idle);
        }
        output(&mut statuses, b"\\");
        assert_eq!(statuses.current(), ProgramStatus::Blocked(BlockedReason::Permission));
        output(&mut statuses, b"\x1b]7501;state=blocked:kind=future\x07");
        assert_eq!(statuses.current(), ProgramStatus::Blocked(BlockedReason::Unspecified));

        let mut replies = 0;
        statuses.observe(b"\x1b]7501;?\x07\x1b]7501;?:states=working\x1b\\", || replies += 1);
        assert_eq!(replies, 1);
        assert_eq!(statuses.current(), ProgramStatus::Blocked(BlockedReason::Unspecified));
    }

    #[test]
    fn malformed_and_oversized_reports_leave_state_intact() {
        let mut statuses = ProgramStatuses::default();
        output(&mut statuses, b"\x1b]7501;state=working\x07");
        for fields in [
            "state=unknown",
            "kind=question",
            "state=done:id=",
            "state=done:id=/bad",
            "state=done:id=bad path",
            "state=done:id=a/b/c/d/e/f/g/h/i",
            "state=done:title=QQ=Q",
            "state=done:msg=Z",
            "state=done:msg=/w==", // Invalid UTF-8.
            "state=done:msg=G1s=", // ESC.
            "state=done:msg=woU=", // A C1 control.
            "state=done:thiskeyistoolongx=a",
        ] {
            output(&mut statuses, format!("\x1b]7501;{fields}\x07").as_bytes());
            assert_eq!(statuses.current(), ProgramStatus::Working, "{fields}");
        }
        let oversized = format!("\x1b]7501;state=error:unknown={}\x1b\\", "a".repeat(MAX_SEQUENCE));
        output(&mut statuses, oversized.as_bytes());
        assert_eq!(statuses.current(), ProgramStatus::Working);
        assert!(statuses.osc.len() <= MAX_SEQUENCE);

        let oversized_text = format!("\x1b]7501;state=error:msg={}\x07", "QkJC".repeat(683));
        output(&mut statuses, oversized_text.as_bytes());
        assert_eq!(statuses.current(), ProgramStatus::Working);
        output(&mut statuses, b"\x1b]7501;state=done:msg=SGVsbG8\x07");
        assert_eq!(statuses.current(), ProgramStatus::Done);
    }

    #[test]
    fn clear_prompt_and_reset_preserve_independent_record_lifetimes() {
        let mut statuses = ProgramStatuses::default();
        output(&mut statuses, b"\x1b]7501;state=done\x07\x1b]7501;state=error:id=build-other\x07");
        output(&mut statuses, b"\x1b]7501;state=working:id=build\x07\x1b]7501;state=blocked:id=build/test:kind=question\x07");
        assert_eq!(statuses.current(), ProgramStatus::Blocked(BlockedReason::Question));
        output(&mut statuses, b"\x1b[?1049h\x1b[!p");
        assert_eq!(statuses.current(), ProgramStatus::Blocked(BlockedReason::Question));
        output(&mut statuses, b"\x1b]7501;state=clear:id=build\x07");
        assert_eq!(statuses.current(), ProgramStatus::Error);
        output(&mut statuses, b"\x1b]7501;state=working:id=build\x07\x1b]133;A;cl=line\x1b\\");
        assert_eq!(statuses.current(), ProgramStatus::Error);
        output(&mut statuses, b"\x1b]7501;state=blocked:kind=auth\x07");
        statuses.foreground_ended();
        assert_eq!(statuses.current(), ProgramStatus::Error);
        output(&mut statuses, b"\x1b]7501;state=clear\x07");
        assert_eq!(statuses.current(), ProgramStatus::Idle);
        output(&mut statuses, b"\x1b]7501;state=error\x07\x1bc");
        assert_eq!(statuses.current(), ProgramStatus::Idle);
    }

    #[test]
    fn record_capacity_evicts_the_oldest_update() {
        let mut statuses = ProgramStatuses::default();
        output(&mut statuses, b"\x1b]7501;state=done\x07");
        for i in 0..MAX_RECORDS {
            output(&mut statuses, format!("\x1b]7501;state=working:id={i}\x07").as_bytes());
        }
        assert_eq!(statuses.records.len(), MAX_RECORDS);
        statuses.foreground_ended();
        assert_eq!(statuses.current(), ProgramStatus::Idle);
    }
}
