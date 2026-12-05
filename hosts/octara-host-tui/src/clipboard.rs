//! Terminal clipboard transport, including multiplexer passthrough.

use crate::FrameWriter;
use octara::tui::{ClipboardContent, ClipboardOutcome, ClipboardSink};

#[path = "clipboard_read.rs"]
mod read;
use std::cell::RefCell;

const MAX_CLIPBOARD_BYTES: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClipboardFormat {
    Direct,
    Tmux,
    Screen,
}

impl ClipboardFormat {
    pub(crate) fn detect() -> Self {
        let term = std::env::var("TERM").unwrap_or_default();
        if std::env::var_os("TMUX").is_some() {
            Self::Tmux
        } else if std::env::var_os("STY").is_some() || term.starts_with("screen") {
            Self::Screen
        } else {
            Self::Direct
        }
    }

    pub(crate) fn read_request(self) -> Vec<u8> {
        self.passthrough(b"\x1b]52;c;?\x07".to_vec())
    }

    pub(crate) fn write_request(self, text: &str) -> Vec<u8> {
        let mut command = Vec::with_capacity(8 + text.len().div_ceil(3) * 4);
        command.extend_from_slice(b"\x1b]52;c;");
        crate::encoding::encode(text.as_bytes(), &mut command);
        command.push(7);
        self.passthrough(command)
    }

    pub(crate) fn passthrough(self, command: Vec<u8>) -> Vec<u8> {
        match self {
            Self::Direct => command,
            Self::Tmux => {
                let mut wrapped = Vec::with_capacity(command.len() + 10);
                wrapped.extend_from_slice(b"\x1bPtmux;");
                for byte in command {
                    if byte == 0x1b {
                        wrapped.push(byte);
                    }
                    wrapped.push(byte);
                }
                wrapped.extend_from_slice(b"\x1b\\");
                wrapped
            }
            Self::Screen => {
                // GNU Screen's DCS payload cap is smaller than a full OSC 52.
                // The outer emulator receives these payloads as one OSC.
                let mut wrapped = Vec::with_capacity(command.len() + command.len().div_ceil(512) * 4);
                for chunk in command.chunks(512) {
                    wrapped.extend_from_slice(b"\x1bP");
                    wrapped.extend_from_slice(chunk);
                    wrapped.extend_from_slice(b"\x1b\\");
                }
                wrapped
            }
        }
    }
}

pub(crate) struct TerminalClipboard<W> {
    writer: RefCell<W>,
    format: ClipboardFormat,
    local: bool,
}

impl<W: FrameWriter> TerminalClipboard<W> {
    pub(crate) fn new(writer: W) -> Self {
        let format = ClipboardFormat::detect();
        let local = writer.local_clipboard() && std::env::var_os("SSH_CONNECTION").is_none() && std::env::var_os("SSH_TTY").is_none();
        Self { writer: RefCell::new(writer), format, local }
    }
}

impl<W: FrameWriter> ClipboardSink for TerminalClipboard<W> {
    fn read(&self) -> ClipboardContent {
        if self.local { read::local() } else { ClipboardContent::Unsupported }
    }

    fn copy(&self, text: &str) -> ClipboardOutcome {
        if text.len() > MAX_CLIPBOARD_BYTES {
            return ClipboardOutcome::Unsupported;
        }
        if self.local && self.format == ClipboardFormat::Direct && copy_local(text) {
            return ClipboardOutcome::Confirmed;
        }
        match self.writer.borrow_mut().write_control(&self.format.write_request(text)) {
            Ok(true) => ClipboardOutcome::SentOsc52,
            _ if self.local && self.format != ClipboardFormat::Direct && copy_local(text) => ClipboardOutcome::Confirmed,
            _ => ClipboardOutcome::Unsupported,
        }
    }
}

#[cfg(target_os = "macos")]
fn copy_local(text: &str) -> bool {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let Ok(mut child) = Command::new("/usr/bin/pbcopy").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else {
        return false;
    };
    let written = child.stdin.take().is_some_and(|mut input| input.write_all(text.as_bytes()).is_ok());
    child.wait().is_ok_and(|status| status.success()) && written
}

#[cfg(not(target_os = "macos"))]
fn copy_local(_text: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc52_passthrough_uses_multiplexer_framing() {
        assert_eq!(ClipboardFormat::Direct.write_request("Octara"), b"\x1b]52;c;T2N0YXJh\x07");
        assert_eq!(ClipboardFormat::Tmux.write_request("Octara"), b"\x1bPtmux;\x1b\x1b]52;c;T2N0YXJh\x07\x1b\\");
        assert_eq!(ClipboardFormat::Screen.read_request(), b"\x1bP\x1b]52;c;?\x07\x1b\\");
        let text = "界".repeat(600);
        let encoded = ClipboardFormat::Screen.write_request(&text);
        let mut payload = Vec::new();
        let mut remaining = encoded.as_slice();
        while !remaining.is_empty() {
            let data = remaining.strip_prefix(b"\x1bP").unwrap();
            let end = data.windows(2).position(|bytes| bytes == b"\x1b\\").unwrap();
            assert!(end <= 512);
            payload.extend_from_slice(&data[..end]);
            remaining = &data[end + 2..];
        }
        assert_eq!(payload, ClipboardFormat::Direct.write_request(&text));
    }
}
