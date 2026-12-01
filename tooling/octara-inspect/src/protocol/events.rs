//! The v1 live event stream carried by the Inspect JSON Lines transport.

use serde::{Deserialize, Serialize};

use super::WindowRef;

pub const EVENT_PROTOCOL: &str = "octara.inspect/1";

/// A window observation changed. Fetch a snapshot to observe its data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowChange {
    pub seq: u64,
    pub window: WindowRef,
    pub observation: Option<u64>,
    pub presented: Option<u64>,
}

/// Each consumer supplies its own last applied sequence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventBatch {
    Items {
        current_seq: u64,
        items: Vec<WindowChange>,
    },
    /// Acquire a fresh snapshot and resume from the sequence carried by it.
    Reset {
        current_seq: u64,
    },
}
