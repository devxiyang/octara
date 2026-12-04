//! Terminal capabilities exposed to an authored root through environment keys.

use crate::model::terminal::TuiCapabilities;
use crate::runtime::{EnvKey, ReadSignal};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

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

pub trait ClipboardSink {
    fn copy(&self, text: &str) -> ClipboardOutcome;
}

pub struct TuiClipboardKey;

impl EnvKey for TuiClipboardKey {
    type Value = Arc<dyn ClipboardSink>;
}

#[derive(Clone)]
pub struct ConsoleLogSink(Arc<Mutex<VecDeque<Arc<str>>>>);

impl Default for ConsoleLogSink {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(VecDeque::with_capacity(256))))
    }
}

impl ConsoleLogSink {
    pub fn log(&self, message: impl Into<Arc<str>>) {
        let mut entries = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if entries.len() == entries.capacity() {
            entries.pop_front();
        }
        entries.push_back(message.into());
    }

    pub fn snapshot(&self) -> Vec<Arc<str>> {
        self.0.lock().unwrap_or_else(|error| error.into_inner()).iter().cloned().collect()
    }
}

pub struct TuiConsoleLogKey;

impl EnvKey for TuiConsoleLogKey {
    type Value = ConsoleLogSink;
}
