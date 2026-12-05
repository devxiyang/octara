//! Terminal capabilities exposed to an authored root through environment keys.

use crate::model::terminal::{ProgramStatus, TuiCapabilities, TuiPalette};
use crate::runtime::{EnvKey, ReadSignal};
use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

pub struct TuiPaletteKey;

impl EnvKey for TuiPaletteKey {
    type Value = ReadSignal<TuiPalette>;
}

pub trait TuiDirectory: Send + Sync {
    /// Publishes an absolute project path to the terminal without changing the process directory.
    fn set_directory(&self, path: &std::path::Path) -> bool;
}

pub struct TuiDirectoryKey;

impl EnvKey for TuiDirectoryKey {
    type Value = Arc<dyn TuiDirectory>;
}

pub struct TuiCapabilitiesKey;

impl EnvKey for TuiCapabilitiesKey {
    type Value = ReadSignal<TuiCapabilities>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardOutcome {
    Confirmed,
    SentOsc52,
    Unsupported,
}

#[derive(Clone, PartialEq, Eq)]
pub enum ClipboardContent {
    Text(String),
    Image { png_bytes: Vec<u8>, width: u32, height: u32 },
    Empty,
    Unsupported,
}

impl std::fmt::Debug for ClipboardContent {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Text(_) => "Text(<redacted>)",
            Self::Image { .. } => "Image(<redacted>)",
            Self::Empty => "Empty",
            Self::Unsupported => "Unsupported",
        })
    }
}

pub trait ClipboardSink {
    fn copy(&self, text: &str) -> ClipboardOutcome;

    fn read(&self) -> ClipboardContent {
        ClipboardContent::Unsupported
    }
}

#[derive(Clone)]
pub struct ConsoleLogSink(Arc<ConsoleLog>);

struct ConsoleLog {
    entries: Mutex<VecDeque<Arc<str>>>,
    paint_micros: AtomicU64,
}

impl Default for ConsoleLogSink {
    fn default() -> Self {
        Self(Arc::new(ConsoleLog { entries: Mutex::new(VecDeque::with_capacity(256)), paint_micros: AtomicU64::new(0) }))
    }
}

impl ConsoleLogSink {
    pub fn log(&self, message: impl Into<Arc<str>>) {
        let mut entries = self.0.entries.lock().unwrap_or_else(|error| error.into_inner());
        if entries.len() == entries.capacity() {
            entries.pop_front();
        }
        entries.push_back(message.into());
    }

    /// The elapsed paint and transport time for the last emitted frame.
    pub fn last_frame_time(&self) -> Option<Duration> {
        let micros = self.0.paint_micros.load(Ordering::Relaxed);
        micros.checked_sub(1).map(Duration::from_micros)
    }

    /// Records the latest frame sample without adding a log entry.
    pub fn record_frame_time(&self, duration: Duration) {
        let micros = duration.as_micros().min(u128::from(u64::MAX - 1)) as u64;
        self.0.paint_micros.store(micros + 1, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> Vec<Arc<str>> {
        self.0.entries.lock().unwrap_or_else(|error| error.into_inner()).iter().cloned().collect()
    }
}

pub struct TuiConsoleLogKey;

impl EnvKey for TuiConsoleLogKey {
    type Value = ConsoleLogSink;
}

/// Queues work to run with the terminal restored, between runtime cycles.
pub trait ProcessHandoffSink: Send + Sync {
    fn request(&self, work: Box<dyn FnOnce() + Send>) -> bool;
}

pub struct TuiProcessHandoffKey;

impl EnvKey for TuiProcessHandoffKey {
    type Value = Arc<dyn ProcessHandoffSink>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProgressState {
    #[default]
    Hidden,
    Indeterminate,
    Normal(u8),
    Error(u8),
    Paused(u8),
}

pub trait TuiWindow: Send + Sync {
    fn set_title(&self, title: &str);
    fn set_progress(&self, progress: ProgressState);
}

pub struct TuiWindowKey;

impl EnvKey for TuiWindowKey {
    type Value = Arc<dyn TuiWindow>;
}

/// Publishes the host program's root status to the controlling terminal.
pub trait TuiProgramStatus: Send + Sync {
    /// Queues the latest state and an optional human-readable message.
    fn set_status(&self, status: ProgramStatus, message: Option<&str>);
}

pub struct TuiProgramStatusKey;

impl EnvKey for TuiProgramStatusKey {
    type Value = Arc<dyn TuiProgramStatus>;
}

pub trait TuiNotification: Send + Sync {
    fn notify(&self, title: Option<&str>, body: &str);
}

pub struct TuiNotificationKey;

impl EnvKey for TuiNotificationKey {
    type Value = Arc<dyn TuiNotification>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UrlOutcome {
    Launched,
    SentOsc52,
    Invalid,
    Unsupported,
}

pub trait TuiUrlOpener: Send + Sync {
    fn open_url(&self, url: &str) -> UrlOutcome;
}

pub struct TuiUrlOpenerKey;

impl EnvKey for TuiUrlOpenerKey {
    type Value = Arc<dyn TuiUrlOpener>;
}
