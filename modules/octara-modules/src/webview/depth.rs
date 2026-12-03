use crate::webview::protocol::{INLINE_ORIGIN, canonical_origin};
use octara::module::ModuleError;
use std::collections::BTreeSet;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;
use url::Url;

/// Website data isolation. Select a profile when mounting the view.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WebViewProfile {
    #[default]
    Default,
    /// Views with the same name share a persistent WebKit data store.
    Persistent(String),
    /// Each mount gets a fresh in-memory data store.
    Ephemeral,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WebsiteDataKind {
    Cookies,
    Cache,
    LocalStorage,
    IndexedDb,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptInjectionTime {
    DocumentStart,
    DocumentEnd,
}

/// App-provided code. Set `main_frame_only` unless subframes should also run it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebViewScript {
    pub source: Arc<str>,
    pub injection_time: ScriptInjectionTime,
    pub main_frame_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CookieId {
    pub name: String,
    pub domain: String,
    pub path: String,
}

impl CookieId {
    pub(crate) fn validate(&self) -> Result<(), ModuleError> {
        let domain = self.domain.strip_prefix('.').unwrap_or(&self.domain);
        let valid_domain = Url::parse(&format!("https://{domain}/"))
            .ok()
            .filter(|url| url.port().is_none())
            .and_then(|url| canonical_origin(&url))
            .is_some_and(|origin| origin.eq_ignore_ascii_case(&format!("https://{domain}")));
        let valid_name = !self.name.is_empty() && self.name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^`_|~".contains(&b));
        let valid_path = self.path.starts_with('/') && self.path.bytes().all(|b| (b' '..=b'~').contains(&b) && b != b';');
        if valid_domain && valid_name && valid_path { Ok(()) } else { Err(ModuleError::InvalidArgs("invalid cookie identity".into())) }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct WebViewCookie {
    pub id: CookieId,
    pub value: String,
    pub secure: bool,
    pub http_only: bool,
    pub expires: Option<SystemTime>,
}

impl fmt::Debug for WebViewCookie {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("WebViewCookie(<redacted>)")
    }
}

impl WebViewCookie {
    pub(crate) fn validate(&self) -> Result<(), ModuleError> {
        self.id.validate()?;
        if !self.value.bytes().all(|b| matches!(b, b'!' | b'#'..=b'+' | b'-'..=b':' | b'<'..=b'[' | b']'..=b'~')) {
            return Err(ModuleError::InvalidArgs("invalid cookie value".into()));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct DownloadId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadDecision {
    /// An absolute path in a directory selected by the application.
    Allow(PathBuf),
    Cancel,
}

impl DownloadDecision {
    pub(crate) fn validate(&self) -> Result<(), ModuleError> {
        if let Self::Allow(path) = self
            && (!path.is_absolute() || path.file_name().is_none() || path.as_os_str().as_encoded_bytes().contains(&0))
        {
            return Err(ModuleError::InvalidArgs("download destination must be an absolute file path".into()));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadOutcome {
    Completed,
    Cancelled,
    Failed,
}

/// Restricts top-level and frame navigations in WebKit. The CSP applies to
/// Octara-owned HTML and custom scheme responses. Remote pages use their own CSP.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebViewSandboxPolicy {
    allowed_origins: Option<BTreeSet<String>>,
    allow_inline_scripts: bool,
    allow_eval: bool,
}

impl WebViewSandboxPolicy {
    /// Restrict to HTTP(S) origins and Octara's private inline document origin.
    /// Each origin must stand alone, without a path, query, credentials or fragment.
    pub fn restrict_to(origins: impl IntoIterator<Item = impl AsRef<str>>) -> Result<Self, ModuleError> {
        let allowed_origins = origins
            .into_iter()
            .map(|origin| {
                Url::parse(origin.as_ref())
                    .ok()
                    .filter(|url| {
                        matches!(url.scheme(), "http" | "https") && url.path() == "/" && url.query().is_none() && url.fragment().is_none()
                    })
                    .and_then(|url| canonical_origin(&url))
                    .ok_or_else(|| ModuleError::InvalidArgs("expected an HTTP or HTTPS origin".into()))
            })
            .collect::<Result<BTreeSet<_>, _>>()?;
        Ok(Self { allowed_origins: Some(allowed_origins), ..Self::default() })
    }

    pub fn allow_inline_scripts(mut self, allowed: bool) -> Self {
        self.allow_inline_scripts = allowed;
        self
    }

    pub fn allow_eval(mut self, allowed: bool) -> Self {
        self.allow_eval = allowed;
        self
    }

    pub fn content_security_policy(&self) -> String {
        let sources = self.allowed_origins.as_ref().map_or_else(
            || "'self' https: http:".to_owned(),
            |origins| std::iter::once("'self'").chain(origins.iter().map(String::as_str)).collect::<Vec<_>>().join(" "),
        );
        let inline = if self.allow_inline_scripts { " 'unsafe-inline'" } else { "" };
        let eval = if self.allow_eval { " 'unsafe-eval'" } else { "" };
        format!("default-src {sources}; script-src {sources}{inline}{eval}; object-src 'none'; base-uri {sources}")
    }

    pub(crate) fn permits_eval(&self) -> bool {
        self.allow_eval
    }

    pub(crate) fn permits(&self, url: &Url) -> bool {
        let origin = canonical_origin(url);
        origin.as_deref() == Some(INLINE_ORIGIN)
            || origin.is_some_and(|origin| self.allowed_origins.as_ref().is_none_or(|origins| origins.contains(&origin)))
    }

    #[cfg(any(test, all(feature = "platform", any(target_os = "macos", target_os = "ios", target_os = "linux", target_arch = "wasm32"))))]
    pub(crate) fn document(&self, document: &str) -> String {
        format!("<!doctype html><meta http-equiv=\"Content-Security-Policy\" content=\"{}\">{document}", self.content_security_policy())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csp_only_uses_canonical_origins_and_precedes_app_html() {
        let policy =
            WebViewSandboxPolicy::restrict_to(["https://APP.example:443", "https://static.example:8443"]).unwrap().allow_eval(true);
        assert!(WebViewSandboxPolicy::restrict_to(["https://example.test/path"]).is_err());
        assert!(WebViewSandboxPolicy::restrict_to(["https://a@example.test"]).is_err());
        assert!(!policy.permits(&Url::parse("https://app.example:444/file").unwrap()));
        assert!(policy.permits(&Url::parse("https://app.example/file").unwrap()));
        let content = policy.content_security_policy();
        assert!(content.contains("script-src 'self' https://app.example https://static.example:8443 'unsafe-eval'"));
        assert!(!content.contains("unsafe-inline"));
        let html = policy.document("<script>run()</script>");
        assert!(html.find("Content-Security-Policy").unwrap() < html.find("<script>").unwrap());
    }
}
