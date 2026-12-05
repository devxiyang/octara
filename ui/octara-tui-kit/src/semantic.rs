//! Shared data construction for TUI semantic observations.

use octara::SemanticValue;

pub(crate) fn object<const N: usize>(fields: [(&str, SemanticValue); N]) -> SemanticValue {
    SemanticValue::Object(fields.into_iter().map(|(key, value)| (key.to_owned(), value)).collect())
}
