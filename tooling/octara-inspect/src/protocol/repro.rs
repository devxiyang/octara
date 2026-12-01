//! Reproduction capture receipts carried by the normal Inspector transport.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};

/// Keep the encoded archive and the rest of its receipt within the line limit.
pub(crate) const MAX_ARCHIVE_BYTES: usize = 23 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReproRecording {
    pub events: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
    /// The compressed archive, encoded in standard base64 for binary-safe transport.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
}

impl ReproRecording {
    #[cfg(all(debug_assertions, feature = "native", not(target_arch = "wasm32")))]
    pub(crate) fn captured(events: usize, trigger: Option<String>, bytes: &[u8]) -> Self {
        Self { events, trigger, archive: Some(STANDARD.encode(bytes)) }
    }

    pub fn decode_archive(&self) -> Result<Option<Vec<u8>>, String> {
        let Some(archive) = self.archive.as_deref() else { return Ok(None) };
        if archive.len() > 4 * MAX_ARCHIVE_BYTES.div_ceil(3) {
            return Err("the encoded reproduction exceeds the Inspector size limit".into());
        }
        let bytes = STANDARD.decode(archive).map_err(|error| format!("invalid reproduction encoding: {error}"))?;
        if bytes.len() > MAX_ARCHIVE_BYTES {
            return Err("the reproduction exceeds the Inspector size limit".into());
        }
        Ok(Some(bytes))
    }
}
