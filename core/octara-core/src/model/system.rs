//! Host ingress that belongs to the application lifecycle.

use crate::model::memory::MemoryPressure;
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use std::{fmt, sync::Arc};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemEvent {
    OpenUrl(UrlPayload),
    MemoryPressure(MemoryPressure),
}

/// How an absolute URL entered the application.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UrlSource {
    ApplicationLaunch,
    Platform,
    SingleInstance,
    BrowserLocation,
    BrowserHistory,
    /// The browser moved between entries already managed by an Octara router.
    BrowserTraversal,
}

/// An absolute incoming URL. The caller decides which schemes and hosts to route.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct UrlPayload {
    url: Arc<str>,
    source: UrlSource,
}

impl UrlPayload {
    pub fn new(url: impl Into<Arc<str>>, source: UrlSource) -> Option<Self> {
        let url = url.into();
        let (scheme, _) = url.split_once(':')?;
        let mut bytes = scheme.bytes();
        if !bytes.next().is_some_and(|first| first.is_ascii_alphabetic())
            || !bytes.all(|byte| byte.is_ascii_alphanumeric() || b"+-.".contains(&byte))
            || url.chars().any(|char| char.is_control() || char.is_whitespace())
        {
            return None;
        }
        Some(Self { url, source })
    }

    pub fn as_str(&self) -> &str {
        &self.url
    }

    pub fn source(&self) -> UrlSource {
        self.source
    }

    pub fn scheme(&self) -> &str {
        self.parts().0
    }

    /// Returns the suffix after the scheme and optional authority.
    pub fn path_query_fragment(&self) -> &str {
        let (_, location) = self.parts();
        location.strip_prefix("//").map_or(location, |authority| authority.find(['/', '?', '#']).map_or("", |index| &authority[index..]))
    }

    fn parts(&self) -> (&str, &str) {
        self.url.split_once(':').expect("validated absolute URL")
    }
}

impl fmt::Debug for UrlPayload {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("UrlPayload").field("source", &self.source).finish_non_exhaustive()
    }
}

impl<'de> Deserialize<'de> for UrlPayload {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            url: Arc<str>,
            source: UrlSource,
        }
        let Wire { url, source } = Wire::deserialize(deserializer)?;
        Self::new(url, source).ok_or_else(|| D::Error::custom("invalid absolute URL"))
    }
}
