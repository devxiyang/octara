//! Host services associated with a real terminal connection.

use crate::FrameWriter;
use crate::clipboard::ClipboardFormat;
use crate::tty::Output;
use octara::tui::{
    ProcessHandoffSink, ProgramStatus, ProgressState, TuiDirectory, TuiNotification, TuiProgramStatus, TuiUrlOpener, TuiWindow, UrlOutcome,
};
#[cfg(not(windows))]
use std::process::{Command, Stdio};
use std::{
    io,
    sync::{Arc, Mutex},
};

type Job = Box<dyn FnOnce() + Send>;

pub(crate) struct Handoff {
    pending: Mutex<Option<Job>>,
    wake: std::sync::Arc<dyn Fn() + Send + Sync>,
}

impl Handoff {
    pub fn new(wake: std::sync::Arc<dyn Fn() + Send + Sync>) -> Self {
        Self { pending: Mutex::default(), wake }
    }

    pub fn take(&self) -> Option<Job> {
        self.pending.lock().expect("process handoff lock poisoned").take()
    }
}

impl ProcessHandoffSink for Handoff {
    fn request(&self, work: Job) -> bool {
        let mut pending = self.pending.lock().expect("process handoff lock poisoned");
        if pending.is_some() {
            return false;
        }
        *pending = Some(work);
        drop(pending);
        (self.wake)();
        true
    }
}

#[derive(Default)]
struct WindowState {
    title: Option<String>,
    directory: Option<std::path::PathBuf>,
    progress: ProgressState,
}

pub(crate) struct Integration {
    output: Output,
    wake: Arc<dyn Fn() + Send + Sync>,
    format: ClipboardFormat,
    kitty: bool,
    enabled: bool,
    remote: bool,
    state: Mutex<WindowState>,
    program_status: Mutex<Option<QueuedStatus>>,
}

struct QueuedStatus {
    command: Vec<u8>,
    pending: bool,
}

impl Integration {
    pub fn new(output: Output, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let term = std::env::var("TERM").unwrap_or_default();
        let format = ClipboardFormat::detect();
        Self {
            output,
            wake,
            format,
            kitty: term.contains("kitty"),
            enabled: term != "dumb",
            remote: std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_TTY").is_some(),
            state: Mutex::default(),
            program_status: Mutex::default(),
        }
    }

    fn send(&self, bytes: Vec<u8>) -> bool {
        self.enabled && self.output.clone().write_control(&self.format.passthrough(bytes)).unwrap_or(false)
    }

    pub fn flush_program_status(&self, resumed: bool) -> io::Result<()> {
        let mut slot = self.program_status.lock().expect("program status lock poisoned");
        if let Some(status) = slot.as_mut()
            && (status.pending || resumed)
        {
            self.output.write_program_status(&status.command)?;
            status.pending = false;
        }
        Ok(())
    }

    pub fn resumed(&self) {
        let state = self.state.lock().expect("terminal integration lock poisoned");
        if let Some(title) = &state.title {
            self.send(title_command(title));
        }
        if let Some(bytes) = state.directory.as_deref().and_then(crate::protocol::directory) {
            self.send(bytes);
        }
        if state.progress != ProgressState::Hidden {
            self.send(progress_command(state.progress));
        }
    }
}

impl TuiProgramStatus for Integration {
    fn set_status(&self, status: ProgramStatus, message: Option<&str>) {
        if !self.enabled {
            return;
        }
        let command = self.format.passthrough(crate::protocol::program_status(status, message));
        let mut slot = self.program_status.lock().expect("program status lock poisoned");
        if slot.as_ref().is_some_and(|status| status.command == command) {
            return;
        }
        *slot = Some(QueuedStatus { command, pending: true });
        drop(slot);
        (self.wake)();
    }
}

fn safe_text(value: &str) -> String {
    value.chars().filter(|ch| !ch.is_control()).take(480).collect()
}

fn title_command(title: &str) -> Vec<u8> {
    format!("\x1b]2;{title}\x1b\\").into_bytes()
}

fn progress_command(progress: ProgressState) -> Vec<u8> {
    let (state, value) = match progress {
        ProgressState::Hidden => (0, 0),
        ProgressState::Normal(value) => (1, value),
        ProgressState::Error(value) => (2, value),
        ProgressState::Indeterminate => (3, 0),
        ProgressState::Paused(value) => (4, value),
    };
    format!("\x1b]9;4;{state};{}\x1b\\", value.min(100)).into_bytes()
}

impl TuiWindow for Integration {
    fn set_title(&self, title: &str) {
        let mut state = self.state.lock().expect("terminal integration lock poisoned");
        let title = safe_text(title);
        if state.title.as_ref() != Some(&title) && self.send(title_command(&title)) {
            state.title = Some(title);
        }
    }

    fn set_progress(&self, progress: ProgressState) {
        let mut state = self.state.lock().expect("terminal integration lock poisoned");
        if state.progress != progress && self.send(progress_command(progress)) {
            state.progress = progress;
        }
    }
}

impl TuiNotification for Integration {
    fn notify(&self, title: Option<&str>, body: &str) {
        let body = safe_text(body);
        let title = title.map(safe_text);
        self.send(notification(self.kitty, title.as_deref(), &body));
    }
}

fn notification(kitty: bool, title: Option<&str>, body: &str) -> Vec<u8> {
    match (kitty, title) {
        (true, Some(title)) => format!("\x1b]99;i=octara:d=0;{title}\x1b\\\x1b]99;i=octara:p=body;{body}\x1b\\"),
        (true, None) => format!("\x1b]99;;{body}\x1b\\"),
        (false, Some(title)) => format!("\x1b]9; {title}: {body}\x1b\\"),
        // The leading space prevents a body beginning with 4; from being parsed as progress.
        (false, None) => format!("\x1b]9; {body}\x1b\\"),
    }
    .into_bytes()
}

fn web_url(url: &str) -> bool {
    if url.len() > 8192 || url.chars().any(|ch| ch.is_control() || ch.is_whitespace() || ch == '\\') {
        return false;
    }
    let Some((scheme, rest)) = url.split_once("://") else { return false };
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !authority.is_empty() && !authority.contains('@')
}

impl TuiUrlOpener for Integration {
    fn open_url(&self, url: &str) -> UrlOutcome {
        if !web_url(url) {
            return UrlOutcome::Invalid;
        }
        if self.remote {
            if self.enabled && self.output.clone().write_control(&self.format.write_request(url)).unwrap_or(false) {
                return UrlOutcome::SentOsc52;
            }
            return UrlOutcome::Unsupported;
        }
        if open_browser(url) { UrlOutcome::Launched } else { UrlOutcome::Unsupported }
    }
}

#[cfg(not(windows))]
fn open_browser(url: &str) -> bool {
    let opener = if cfg!(target_os = "macos") { "/usr/bin/open" } else { "xdg-open" };
    let Ok(mut child) = Command::new(opener).arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else {
        return false;
    };
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    true
}

#[cfg(windows)]
fn open_browser(url: &str) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let url: Vec<u16> = url.encode_utf16().chain([0]).collect();
    // The URL is a NUL-terminated argument and is passed as a document, without a shell command line.
    unsafe { ShellExecuteW(std::ptr::null_mut(), std::ptr::null(), url.as_ptr(), std::ptr::null(), std::ptr::null(), 1) as isize > 32 }
}

impl TuiDirectory for Integration {
    fn set_directory(&self, path: &std::path::Path) -> bool {
        if self.remote {
            return false;
        }
        let Some(bytes) = crate::protocol::directory(path) else { return false };
        let mut state = self.state.lock().expect("terminal integration lock poisoned");
        if state.directory.as_deref() == Some(path) {
            return true;
        }
        if self.send(bytes) {
            state.directory = Some(path.to_owned());
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_protocols_keep_payloads_inside_one_control_string() {
        assert_eq!(title_command(&safe_text("x\x1b]2;new\x07")), b"\x1b]2;x]2;new\x1b\\");
        assert_eq!(progress_command(ProgressState::Paused(255)), b"\x1b]9;4;4;100\x1b\\");
        assert_eq!(notification(false, None, "4;0"), b"\x1b]9; 4;0\x1b\\");
        assert_eq!(notification(true, Some("Build"), "Done"), b"\x1b]99;i=octara:d=0;Build\x1b\\\x1b]99;i=octara:p=body;Done\x1b\\");
    }

    #[test]
    fn navigation_accepts_only_absolute_web_urls() {
        assert!(web_url("https://example.org/path?q=2"));
        assert!(web_url("HTTP://[::1]:8080/"));
        for url in
            ["javascript:alert(1)", "file:///tmp/demo", "//sample.org", "https:///etc", "https:// user", "https://x\x1b", "https://user@x"]
        {
            assert!(!web_url(url), "{url}");
        }
    }
}
