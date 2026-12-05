use octara::tui::ClipboardContent;
use std::io::Read;
use std::process::{Command, Stdio};

const MAX_BYTES: u64 = 16 * 1024 * 1024;

fn capture(program: &str, args: &[&str], limit: u64) -> Option<Vec<u8>> {
    let mut child = Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut bytes = Vec::new();
    let read = child.stdout.take()?.take(limit + 1).read_to_end(&mut bytes);
    if read.is_err() || bytes.len() as u64 > limit {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    child.wait().ok()?.success().then_some(bytes)
}

fn png_bytes(bytes: Vec<u8>) -> Option<ClipboardContent> {
    if bytes.get(..16)? != b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
    (width != 0 && height != 0).then_some(ClipboardContent::Image { png_bytes: bytes, width, height })
}

fn text(bytes: Vec<u8>) -> ClipboardContent {
    match String::from_utf8(bytes) {
        Ok(value) if value.is_empty() => ClipboardContent::Empty,
        Ok(value) => ClipboardContent::Text(value),
        Err(_) => ClipboardContent::Unsupported,
    }
}

#[cfg(target_os = "macos")]
pub(super) fn local() -> ClipboardContent {
    let png = capture("/usr/bin/osascript", &["-e", "the clipboard as «class PNGf»"], 2 * MAX_BYTES + 64).and_then(|bytes| {
        let text = std::str::from_utf8(&bytes).ok()?.trim();
        let hex = text.strip_prefix("«data PNGf")?.strip_suffix('»')?;
        if !hex.len().is_multiple_of(2) {
            return None;
        }
        let bytes =
            (0..hex.len()).step_by(2).map(|index| u8::from_str_radix(hex.get(index..index + 2)?, 16).ok()).collect::<Option<Vec<_>>>()?;
        png_bytes(bytes)
    });
    png.or_else(|| capture("/usr/bin/pbpaste", &["-Prefer", "txt"], MAX_BYTES).map(text)).unwrap_or(ClipboardContent::Unsupported)
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(super) fn local() -> ClipboardContent {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return capture("wl-paste", &["--type", "image/png", "--no-newline"], MAX_BYTES)
            .and_then(png_bytes)
            .or_else(|| capture("wl-paste", &["--type", "text", "--no-newline"], MAX_BYTES).map(text))
            .unwrap_or(ClipboardContent::Unsupported);
    }
    if std::env::var_os("DISPLAY").is_some() {
        return capture("xclip", &["-selection", "clipboard", "-out", "-target", "image/png"], MAX_BYTES)
            .and_then(png_bytes)
            .or_else(|| capture("xclip", &["-selection", "clipboard", "-out", "-target", "UTF8_STRING"], MAX_BYTES).map(text))
            .unwrap_or(ClipboardContent::Unsupported);
    }
    ClipboardContent::Unsupported
}

#[cfg(windows)]
pub(super) fn local() -> ClipboardContent {
    const READ: &str = r#"
       Add-Type -AssemblyName System.Windows.Forms
       $stream = [Console]::OpenStandardOutput()
       if ([Windows.Forms.Clipboard]::ContainsImage()) {
           $image = [Windows.Forms.Clipboard]::GetImage()
           $image.Save($stream, [Drawing.Imaging.ImageFormat]::Png)
           $image.Dispose()
       } elseif ([Windows.Forms.Clipboard]::ContainsText()) {
           $bytes = [Text.Encoding]::UTF8.GetBytes([Windows.Forms.Clipboard]::GetText())
           $stream.WriteByte(0)
           $stream.Write($bytes, 0, $bytes.Length)
       }
    "#;
    let Some(mut bytes) = capture("powershell.exe", &["-NoLogo", "-NoProfile", "-NonInteractive", "-Sta", "-Command", READ], MAX_BYTES)
    else {
        return ClipboardContent::Unsupported;
    };
    match bytes.first() {
        None => ClipboardContent::Empty,
        Some(0) => {
            bytes.remove(0);
            text(bytes)
        }
        Some(_) => png_bytes(bytes).unwrap_or(ClipboardContent::Unsupported),
    }
}

#[cfg(not(any(unix, windows)))]
pub(super) fn local() -> ClipboardContent {
    ClipboardContent::Unsupported
}
