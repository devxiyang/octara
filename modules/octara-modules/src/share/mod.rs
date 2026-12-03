//! Presents user-initiated system sharing.
//!
//! Register [module] with `AppDefinition::with_module`, then issue [PresentShare]
//! from a window's user-action handler. The Web Share API requires transient
//! activation in a secure browser context. On Linux this module opens an email
//! composer through the XDG Desktop Portal. [mock] supplies scripted outcomes
//! and records payloads in memory for deterministic tests.

use std::any::Any;
use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex};

use octara::module::{CallTicket, ModuleCall, ModuleCallCx, ModuleError, ModuleId, OctaraModule};

#[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios")))]
mod apple;
#[cfg(all(feature = "platform", target_os = "linux"))]
mod linux;
#[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
mod web;

pub const ID: ModuleId = ModuleId("octara.share");

/// Contents to hand to the system share interface.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SharePayload {
    pub title: Option<String>,
    pub text: Option<String>,
    /// An absolute link. Provide local file contents explicitly through [Self::files].
    pub url: Option<String>,
    pub files: Vec<ShareFile>,
}

impl fmt::Debug for SharePayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SharePayload(<redacted>)")
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ShareFile {
    /// A filename without path components.
    pub name: String,
    /// MIME type hint for the receiving share service.
    pub media_type: String,
    pub bytes: Vec<u8>,
}

impl fmt::Debug for ShareFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ShareFile(<redacted>)")
    }
}

/// Opens the platform share interface for the requesting window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresentShare(pub SharePayload);

impl ModuleCall for PresentShare {
    const MODULE: ModuleId = ID;
    const METHOD: &'static str = "present_share";
    const SENSITIVE: bool = true;
    type Output = ShareOutcome;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShareOutcome {
    /// The platform handed the payload to a sharing service.
    Completed,
    /// The share interface was dismissed.
    Dismissed,
}

type Result<T> = std::result::Result<T, ModuleError>;

impl SharePayload {
    fn validate(&self) -> Result<()> {
        if [&self.title, &self.text, &self.url].into_iter().flatten().all(String::is_empty) && self.files.is_empty() {
            return Err(ModuleError::InvalidArgs("sharing requires content".into()));
        }
        if [&self.title, &self.text].into_iter().flatten().any(|value| value.contains('\0')) {
            return Err(ModuleError::InvalidArgs("share text cannot contain NUL".into()));
        }
        if let Some(link) = &self.url
            && (link.contains('\0') || !url::Url::parse(link).is_ok_and(|url| url.scheme() != "file"))
        {
            return Err(ModuleError::InvalidArgs("sharing requires a valid absolute link".into()));
        }
        for file in &self.files {
            if file.name.is_empty() || matches!(file.name.as_str(), "." | "..") || file.name.contains(['/', '\\', '\0']) {
                return Err(ModuleError::InvalidArgs("a shared file name must be a single filename".into()));
            }
            if file.media_type.contains('\0') {
                return Err(ModuleError::InvalidArgs("a shared file media type cannot contain NUL".into()));
            }
        }
        Ok(())
    }
}

/// Creates a module that uses the current platform's share interface.
pub fn module() -> impl OctaraModule {
    Share::default()
}

/// Creates a deterministic sharing module that defaults to dismissal.
pub fn mock() -> MockShare {
    MockShare::default()
}

/// In-memory sharing module used by [mock].
#[derive(Default)]
pub struct MockShare {
    handle: MockShareHandle,
}

impl MockShare {
    /// Returns a handle that can script responses and inspect captured payloads.
    pub fn handle(&self) -> MockShareHandle {
        self.handle.clone()
    }
}

/// Controls the mock without going through platform APIs.
#[derive(Clone, Default)]
pub struct MockShareHandle(Arc<Mutex<MockState>>);

#[derive(Default)]
struct MockState {
    outcomes: VecDeque<ShareOutcome>,
    payloads: Vec<SharePayload>,
}

impl MockShareHandle {
    /// Queues an outcome for the next accepted call.
    pub fn push_outcome(&self, outcome: ShareOutcome) {
        self.0.lock().expect("share mock").outcomes.push_back(outcome);
    }

    /// Drains the accepted payloads in call order.
    pub fn take_payloads(&self) -> Vec<SharePayload> {
        std::mem::take(&mut self.0.lock().expect("share mock").payloads)
    }
}

impl OctaraModule for MockShare {
    fn id(&self) -> ModuleId {
        ID
    }

    fn call(&mut self, _: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        let result = decode(request, cx).map(|payload| {
            let mut state = self.handle.0.lock().expect("share mock");
            state.payloads.push(payload);
            state.outcomes.pop_front().unwrap_or(ShareOutcome::Dismissed)
        });
        let _ = cx.reply::<PresentShare>(result);
    }
}

#[derive(Default)]
struct Share {
    #[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios")))]
    native: apple::Share,
    #[cfg(all(feature = "platform", target_os = "linux"))]
    native: linux::Share,
}

impl Share {
    fn present(&mut self, ticket: CallTicket, payload: SharePayload, cx: &mut ModuleCallCx<'_>) -> Result<()> {
        match cx.host_kind() {
            #[cfg(all(feature = "platform", target_os = "macos"))]
            octara::module::HostSurfaceKind::MacOs => self.native.present(ticket, payload, cx),
            #[cfg(all(feature = "platform", target_os = "ios"))]
            octara::module::HostSurfaceKind::Ios => self.native.present(ticket, payload, cx),
            #[cfg(all(feature = "platform", target_os = "linux"))]
            octara::module::HostSurfaceKind::Linux => self.native.present(ticket, payload, cx),
            #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
            octara::module::HostSurfaceKind::Web => web::present(ticket, payload, cx),
            _ => {
                let _ = (ticket, payload);
                Err(ModuleError::Unavailable)
            }
        }
    }
}

impl OctaraModule for Share {
    fn id(&self) -> ModuleId {
        ID
    }

    fn call(&mut self, ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        if let Err(error) = decode(request, cx).and_then(|payload| self.present(ticket, payload, cx)) {
            let _ = cx.reply::<PresentShare>(Err(error));
        }
    }

    #[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios")))]
    fn cancel(&mut self, ticket: CallTicket) {
        self.native.cancel(ticket);
    }

    #[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios", target_os = "linux")))]
    fn shutdown(&mut self) {
        self.native = Default::default();
    }
}

fn decode(request: Box<dyn Any>, cx: &ModuleCallCx<'_>) -> Result<SharePayload> {
    let PresentShare(payload) = cx.downcast::<PresentShare>(request)?;
    payload.validate()?;
    Ok(payload)
}
