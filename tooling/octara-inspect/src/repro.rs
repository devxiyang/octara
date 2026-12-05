//! Compact deterministic repro archives and their capture-side reference data.

mod reference;
#[cfg(all(test, feature = "native", not(target_arch = "wasm32")))]
mod tests;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
mod verify;

pub use octara::runtime::app::RandomState;
pub use reference::{Reference, WindowReference};
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub use verify::{RecordedMocks, Verification};

use crate::replay::{ClockMode, Event, Replay, ReplayError};
use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};
use octara::{App, AppError, CycleReceipt, runtime::RestartState};
use octara_core::model::{geometry::WindowViewport, identity::WindowId, window::SystemPreferences};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    io::{self, Read, Write},
    time::Duration,
};

const MAGIC: &[u8] = b"OCTARA-REPRO\x01";
const MAX_UNCOMPRESSED_BYTES: usize = 64 * 1024 * 1024;

/// An archive refers to a matching application entry point supplied by the replay runner.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Archive {
    pub app: String,
    pub initial: Initial,
    pub trace: Replay,
    pub cycles: Vec<CycleRecord>,
    pub reference: Reference,
}

impl Archive {
    pub fn read(mut source: impl Read) -> Result<Self, ReproError> {
        let mut magic = [0; MAGIC.len()];
        source.read_exact(&mut magic)?;
        if magic != MAGIC {
            return Err(ReproError::Invalid("unsupported repro archive header"));
        }
        let mut json = Vec::new();
        MultiGzDecoder::new(source).take(MAX_UNCOMPRESSED_BYTES as u64 + 1).read_to_end(&mut json)?;
        if json.len() > MAX_UNCOMPRESSED_BYTES {
            return Err(ReproError::TooLarge);
        }
        let archive: Self = serde_json::from_slice(&json)?;
        archive.validate()?;
        Ok(archive)
    }

    pub fn write(&self, mut destination: impl Write) -> Result<(), ReproError> {
        self.validate()?;
        let json = serde_json::to_vec(self)?;
        if json.len() > MAX_UNCOMPRESSED_BYTES {
            return Err(ReproError::TooLarge);
        }
        destination.write_all(MAGIC)?;
        let mut compressed = GzEncoder::new(destination, Compression::fast());
        compressed.write_all(&json)?;
        compressed.finish()?;
        Ok(())
    }

    fn validate(&self) -> Result<(), ReproError> {
        if self.app.trim().is_empty() {
            return Err(ReproError::Invalid("the archive requires an application entry point"));
        }
        if self.trace.namespace() != self.initial.namespace {
            return Err(ReproError::Invalid("the initial namespace and trace namespace differ"));
        }
        if self.initial.mount_after_entries.is_some_and(|index| index > self.trace.entries().len()) {
            return Err(ReproError::Invalid("the mount boundary is outside the recorded trace"));
        }
        if self.reference.at < self.initial.clock
            || self.trace.entries().iter().any(|entry| entry.at < self.initial.clock || entry.at > self.reference.at)
        {
            return Err(ReproError::Invalid("recorded time is outside the initial and final clock range"));
        }
        if self.trace.entries().windows(2).any(|pair| pair[0].at > pair[1].at) {
            return Err(ReproError::Invalid("repro trace timestamps must be monotonic"));
        }
        if self.trace.entries().iter().any(|entry| match &entry.event {
            Event::Clock { to, mode: ClockMode::ManualSettle } => *to != entry.at,
            Event::Clock { to, .. } | Event::Frame { time: Some(to), .. } => *to < entry.at || *to > self.reference.at,
            _ => false,
        }) {
            return Err(ReproError::Invalid("a recorded operation has an invalid virtual clock target"));
        }
        if self.initial.windows.iter().any(|window| {
            let viewport = window.viewport.clone();
            !viewport.size.width.is_finite()
                || viewport.size.width < 0.0
                || !viewport.size.height.is_finite()
                || viewport.size.height < 0.0
                || !viewport.scale.is_finite()
                || viewport.scale <= 0.0
        }) {
            return Err(ReproError::Invalid("invalid initial window viewport"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Initial {
    pub restart: RestartState,
    pub windows: Vec<InitialWindow>,
    pub preferences: SystemPreferences,
    pub clock: Duration,
    pub namespace: [u64; 2],
    pub frame_interval: Duration,
    pub telemetry: bool,
    pub system_fonts: bool,
    pub supports_window_vibrancy: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub random: Option<RandomState>,
    /// If present, replay recorded pre-mount host work before mounting the prepared application.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_after_entries: Option<usize>,
}

impl Initial {
    pub fn capture(app: &App) -> Self {
        #[cfg(debug_assertions)]
        let restart = app.export_dev_restart();
        #[cfg(not(debug_assertions))]
        let restart = app.export_persisted();
        Self {
            restart,
            windows: InitialWindow::capture(app),
            preferences: app.runtime().host_system_preferences(),
            clock: app.runtime().now(),
            namespace: app.runtime().namespace(),
            frame_interval: app.runtime().host_frame_interval(),
            telemetry: app.runtime().frame_telemetry_enabled(),
            system_fonts: false,
            supports_window_vibrancy: false,
            random: app.runtime().deterministic_random().map(|random| random.state()),
            mount_after_entries: None,
        }
    }

    pub fn capture_mount(&mut self, app: &App, entry_count: usize) {
        self.windows = InitialWindow::capture(app);
        if self.random.is_none() {
            self.random = app.runtime().deterministic_random().map(|random| RandomState::from_seed(random.state().seed));
        }
        self.mount_after_entries = Some(entry_count);
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InitialWindow {
    pub id: WindowId,
    pub persistence_key: Option<String>,
    pub viewport: WindowViewport,
    pub touch: bool,
    /// Display cadence reported for this window at the initial observation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_interval: Option<Duration>,
}

impl InitialWindow {
    fn capture(app: &App) -> Vec<Self> {
        app.runtime()
            .windows()
            .map(|(&id, window)| Self {
                id,
                persistence_key: window.options().persistence_key.clone(),
                viewport: window.options().viewport.clone(),
                touch: window.options().touch,
                frame_interval: window.host_frame_interval(),
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CycleRecord {
    pub at: Duration,
    pub delivered: bool,
    pub handled: bool,
    pub rounds: usize,
}

impl CycleRecord {
    pub fn new(at: Duration, receipt: CycleReceipt) -> Self {
        Self { at, delivered: receipt.delivered, handled: receipt.handled, rounds: receipt.rounds }
    }
}

#[derive(Debug)]
pub enum ReproError {
    Io(io::Error),
    Json(serde_json::Error),
    Cycle(AppError),
    Replay(ReplayError),
    Invalid(&'static str),
    TooLarge,
    Capture { window: WindowId, reason: String },
    WrongApp { expected: String, actual: String },
    Redacted { count: usize },
    Divergence { component: &'static str, index: usize },
}

impl fmt::Display for ReproError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "could not read or write the repro archive: {error}"),
            Self::Json(error) => write!(f, "invalid repro archive data: {error}"),
            Self::Cycle(error) => write!(f, "repro runtime cycle failed: {error}"),
            Self::Replay(error) => write!(f, "could not replay the input trace: {error}"),
            Self::Invalid(reason) => f.write_str(reason),
            Self::TooLarge => f.write_str("the repro archive exceeds the 64 MiB decoded size limit"),
            Self::Capture { window, reason } => write!(f, "could not capture reference pixels for {window:?}: {reason}"),
            Self::WrongApp { expected, actual } => {
                write!(f, "repro requires application entry {expected}, replay runner supplied {actual}")
            }
            Self::Redacted { count } => write!(f, "repro contains {count} privacy-redacted records and cannot be verified exactly"),
            Self::Divergence { component, index } => write!(f, "repro diverged in {component} at index {index}"),
        }
    }
}

impl std::error::Error for ReproError {}

impl From<io::Error> for ReproError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for ReproError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

impl From<AppError> for ReproError {
    fn from(error: AppError) -> Self {
        Self::Cycle(error)
    }
}

impl From<ReplayError> for ReproError {
    fn from(error: ReplayError) -> Self {
        Self::Replay(error)
    }
}
