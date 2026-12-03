use core::fmt;
use serde::{Serialize, Serializer};

/// The safe wire and diagnostic representation of an undisclosed value.
pub const REDACTION_MARKER: &str = "[REDACTED]";

/// A payload that formats and serializes only as [REDACTION_MARKER].
///
/// Applications and platform adapters use [SensitiveCx] when disclosure is
/// part of their job.
///
/// ```compile_fail
/// use octara_core::model::privacy::Redacted;
/// let key = Redacted::new("secret");
/// let raw: &str = &*key;
/// ```
#[repr(transparent)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Redacted<T>(T);

impl<T> Redacted<T> {
    pub const fn new(value: T) -> Self {
        Self(value)
    }
}

impl<T> From<T> for Redacted<T> {
    fn from(value: T) -> Self {
        Self::new(value)
    }
}

impl From<&str> for Redacted<String> {
    fn from(value: &str) -> Self {
        Self::new(value.into())
    }
}

impl<T> fmt::Debug for Redacted<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(REDACTION_MARKER)
    }
}

impl<T> fmt::Display for Redacted<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(REDACTION_MARKER)
    }
}

impl<T> Serialize for Redacted<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(REDACTION_MARKER)
    }
}

/// The explicit disclosure point for sensitive payloads.
///
/// Review each disclosure call and its destination as part of the
/// application's privacy boundary. The static purpose documents the need.
pub struct SensitiveCx {
    _private: (),
}

impl SensitiveCx {
    #[track_caller]
    pub fn with<R>(purpose: &'static str, use_sensitive: impl FnOnce(&Self) -> R) -> R {
        assert!(!purpose.is_empty(), "sensitive access requires a purpose");
        use_sensitive(&Self { _private: () })
    }

    pub fn expose<'a, T>(&self, value: &'a Redacted<T>) -> &'a T {
        &value.0
    }

    pub fn into_inner<T>(&self, value: Redacted<T>) -> T {
        value.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting_and_serialization_hide_even_unformattable_values() {
        struct Private;
        let value = Redacted::new(Private);
        assert_eq!(format!("{value:#?} {value}"), "[REDACTED] [REDACTED]");
        assert_eq!(serde_json::to_string(&[value]).unwrap(), r#"["[REDACTED]"]"#);
        let value = Redacted::new(String::from("private"));
        assert_eq!(SensitiveCx::with("verify authorized disclosure", |cx| cx.into_inner(value)), "private");
    }
}
