//! Device biometrics and browser WebAuthn for Octara.
//!
//! Register [module] to use Apple LocalAuthentication or Linux fprintd. On the
//! web, call [Authenticate::WebAuthn] from a user gesture with a challenge from
//! your relying party, then submit the returned assertion for server verification.
//! WebAuthn user verification can use the authenticator's PIN or device unlock.
//!
//! When packaging for iOS, set `face_id_usage_description` under
//! `[modules."octara.biometrics"]` in `octara.toml`. On Linux, fprintd uses
//! the current user's enrolled fingerprints and checks desktop authorization
//! through polkit. Prompt the user to touch their fingerprint reader in your UI.
//!
//! Calls redact their arguments and replies from inspection and replay. Use
//! [mock] with `default-features = false` for a pure Rust headless dependency.

use std::{any::Any, collections::VecDeque};

use octara::module::{CallTicket, ModuleCall, ModuleCallCx, ModuleError, ModuleId, OctaraModule};
use octara::{Redacted, SensitiveCx};

#[cfg(all(feature = "platform", any(target_os = "ios", target_os = "macos")))]
mod apple;
#[cfg(all(feature = "platform", target_os = "linux"))]
mod linux;
#[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
mod web;

pub const ID: ModuleId = ModuleId("octara.biometrics");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BiometricKind {
    Fingerprint,
    Face,
    Other,
    WebAuthn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BiometricCapability {
    Available(BiometricKind),
    NotEnrolled(BiometricKind),
    LockedOut(BiometricKind),
    Restricted,
    Unavailable,
}

/// Checks whether the active platform supports user verification without prompting.
pub struct GetBiometricCapability;

impl ModuleCall for GetBiometricCapability {
    const MODULE: ModuleId = ID;
    const METHOD: &'static str = "get_biometric_capability";
    const SENSITIVE: bool = true;
    type Output = BiometricCapability;
}

/// Requests a user verification prompt.
#[derive(Debug)]
pub enum Authenticate {
    /// Verify the enrolled device user with the OS biometric policy.
    Native { reason: Redacted<String> },
    /// Ask a browser authenticator to sign the relying party's challenge.
    WebAuthn(WebAuthnRequest),
}

/// Binary challenge and credentials supplied by a WebAuthn relying party.
#[derive(Debug)]
pub struct WebAuthnRequest {
    pub challenge: Redacted<Vec<u8>>,
    /// Defaults to the current origin's effective domain.
    pub relying_party_id: Redacted<Option<String>>,
    /// An empty list allows discovery of credentials for the relying party.
    pub allowed_credentials: Redacted<Vec<Vec<u8>>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Authentication {
    NativeVerified,
    /// The relying party must verify this assertion before accepting it.
    WebAuthn(WebAuthnAssertion),
}

/// The fields sent to the relying party to verify a WebAuthn assertion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebAuthnAssertion {
    pub credential_id: Redacted<Vec<u8>>,
    pub client_data_json: Redacted<Vec<u8>>,
    pub authenticator_data: Redacted<Vec<u8>>,
    pub signature: Redacted<Vec<u8>>,
    pub user_handle: Redacted<Option<Vec<u8>>>,
}

impl ModuleCall for Authenticate {
    const MODULE: ModuleId = ID;
    const METHOD: &'static str = "authenticate";
    const SENSITIVE: bool = true;
    type Output = Authentication;
}

impl Authenticate {
    fn validate(&self) -> Result<(), ModuleError> {
        SensitiveCx::with("validate biometric request fields", |cx| match self {
            Self::Native { reason } if cx.expose(reason).trim().is_empty() || cx.expose(reason).contains('\0') => {
                Err(ModuleError::InvalidArgs("authentication requires a nonempty reason without NULs".into()))
            }
            Self::WebAuthn(request)
                if cx.expose(&request.challenge).len() < 16
                    || cx.expose(&request.relying_party_id).as_ref().is_some_and(|id| id.trim().is_empty() || id.contains('\0'))
                    || cx.expose(&request.allowed_credentials).iter().any(Vec::is_empty) =>
            {
                Err(ModuleError::InvalidArgs("WebAuthn requires a challenge of at least 16 bytes and valid credential options".into()))
            }
            _ => Ok(()),
        })
    }
}

/// Installs the biometrics backend for the active host.
pub fn module() -> impl OctaraModule {
    Biometrics
}

/// Creates a pure Rust authenticator that verifies native requests by default.
pub fn mock() -> MockBiometrics {
    MockBiometrics { capability: BiometricCapability::Available(BiometricKind::Fingerprint), outcomes: VecDeque::new() }
}

pub struct MockBiometrics {
    capability: BiometricCapability,
    outcomes: VecDeque<Result<Authentication, ModuleError>>,
}

impl MockBiometrics {
    pub fn with_capability(mut self, capability: BiometricCapability) -> Self {
        self.capability = capability;
        self
    }

    /// Queues a result for the next valid authentication request.
    pub fn with_outcome(mut self, outcome: Result<Authentication, ModuleError>) -> Self {
        self.outcomes.push_back(outcome);
        self
    }

    fn authenticate(&mut self, call: Authenticate) -> Result<Authentication, ModuleError> {
        call.validate()?;
        if let Some(outcome) = self.outcomes.pop_front() {
            return outcome;
        }
        match (call, self.capability) {
            (Authenticate::Native { .. }, BiometricCapability::Available(_)) => Ok(Authentication::NativeVerified),
            (_, BiometricCapability::Restricted | BiometricCapability::LockedOut(_)) => Err(ModuleError::PermissionDenied),
            _ => Err(ModuleError::Unavailable),
        }
    }
}

impl OctaraModule for MockBiometrics {
    fn id(&self) -> ModuleId {
        ID
    }

    fn call(&mut self, ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        route(Some(self), ticket, request, cx);
    }
}

struct Biometrics;

impl OctaraModule for Biometrics {
    fn id(&self) -> ModuleId {
        ID
    }

    fn call(&mut self, ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        route(None, ticket, request, cx);
    }
}

fn route(mock: Option<&mut MockBiometrics>, ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
    let result = match cx.method() {
        GetBiometricCapability::METHOD => cx.downcast::<GetBiometricCapability>(request).and_then(|_| {
            if let Some(mock) = mock { cx.reply::<GetBiometricCapability>(Ok(mock.capability)) } else { capability(ticket, cx) }
        }),
        Authenticate::METHOD => cx.downcast::<Authenticate>(request).and_then(|call| {
            if let Some(mock) = mock {
                cx.reply::<Authenticate>(mock.authenticate(call))
            } else {
                call.validate()?;
                authenticate(call, ticket, cx)
            }
        }),
        _ => Err(ModuleError::Unavailable),
    };
    if let Err(error) = result {
        let _ = cx.reply_erased(Err(error));
    }
}

fn capability(ticket: CallTicket, cx: &mut ModuleCallCx<'_>) -> Result<(), ModuleError> {
    match cx.host_kind() {
        #[cfg(all(feature = "platform", any(target_os = "ios", target_os = "macos")))]
        octara::module::HostSurfaceKind::Ios | octara::module::HostSurfaceKind::MacOs => {
            cx.reply::<GetBiometricCapability>(Ok(apple::capability()))
        }
        #[cfg(all(feature = "platform", target_os = "linux"))]
        octara::module::HostSurfaceKind::Linux => cx.run_async::<GetBiometricCapability, _>(ticket, |_| linux::capability()),
        #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
        octara::module::HostSurfaceKind::Web => cx.run_async::<GetBiometricCapability, _>(ticket, |_| web::capability()),
        _ => {
            let _ = ticket;
            cx.reply::<GetBiometricCapability>(Ok(BiometricCapability::Unavailable))
        }
    }
}

fn authenticate(call: Authenticate, ticket: CallTicket, cx: &mut ModuleCallCx<'_>) -> Result<(), ModuleError> {
    match (cx.host_kind(), call) {
        #[cfg(all(feature = "platform", any(target_os = "ios", target_os = "macos")))]
        (octara::module::HostSurfaceKind::Ios | octara::module::HostSurfaceKind::MacOs, Authenticate::Native { reason }) => cx
            .run_async::<Authenticate, _>(ticket, |_| {
                apple::authenticate(SensitiveCx::with("pass the reason to the native biometric prompt", |cx| cx.into_inner(reason)))
            }),
        #[cfg(all(feature = "platform", target_os = "linux"))]
        (octara::module::HostSurfaceKind::Linux, Authenticate::Native { .. }) => {
            cx.run_async::<Authenticate, _>(ticket, linux::authenticate)
        }
        #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
        (octara::module::HostSurfaceKind::Web, Authenticate::WebAuthn(request)) => {
            let pending = web::begin(request)?;
            cx.run_async::<Authenticate, _>(ticket, |_| pending.complete())
        }
        _ => {
            let _ = ticket;
            Err(ModuleError::Unavailable)
        }
    }
}
