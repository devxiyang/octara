//! Store application credentials with Apple Keychain, Linux Secret Service, or browser Web Crypto.
//!
//! Every call redacts both its arguments and its reply from inspection and replay. Use an
//! application-specific service identifier, such as a reverse-DNS app name, to distinguish your
//! entries within a Linux user's keyring. [module] uses Apple's Data Protection Keychain on
//! macOS and iOS, where [AccessPolicy] controls item accessibility. Use
//! [module_with_macos_keychain] to opt into the macOS login keychain for local development
//! or command-line tools. To add Keychain access groups when packaging an app, set the
//! `keychain_access_groups` array under `[modules."octara.secure_store"]` in `octara.toml`.
//! On Linux, access depends on the user's default keyring and its unlock policy.
//!
//! In a browser, secret payloads are encrypted using AES-GCM and an origin-scoped, non-extractable
//! key persisted in IndexedDB. Code running on the same origin can use the key. Keep unrelated
//! or untrusted apps on separate origins. Clearing the origin's site data deletes the credentials.
//! Use [mock] with `default-features = false` for a pure Rust headless dependency.

use std::{any::Any, collections::BTreeMap};

use octara::module::{CallTicket, ModuleCall, ModuleCallCx, ModuleError, ModuleId, OctaraModule};
use octara::{Redacted, SensitiveCx};

#[cfg(all(feature = "platform", any(target_os = "ios", target_os = "macos")))]
mod apple;
#[cfg(all(feature = "platform", target_os = "linux"))]
mod linux;
#[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
mod web;

pub const ID: ModuleId = ModuleId("octara.secure_store");

/// The iOS and macOS Keychain accessibility class for a credential.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AccessPolicy {
    /// Available when the device is unlocked.
    #[default]
    WhenUnlocked,
    /// Available after the first unlock following boot, including during background work.
    AfterFirstUnlock,
    /// Available when unlocked and excluded from migration to another device.
    WhenUnlockedThisDeviceOnly,
}

/// Selects the Keychain implementation for secure store calls on macOS.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MacOsKeychain {
    /// Use the Data Protection Keychain. Missing-entitlement errors include a diagnostic.
    #[default]
    DataProtection,
    /// Use the file-based Keychain. In a standard user session this writes to the login
    /// keychain and searches the user's keychain list. Keychain ACLs and lock settings
    /// govern access.
    Login,
    /// Try the Data Protection Keychain for each call. Retry with [Self::Login] only
    /// when Keychain Services reports a missing entitlement. The stores are independent,
    /// so changing entitlements can change which credentials are visible.
    ///
    /// macOS can report a missing entitlement as an absent item during a read. In that
    /// case the read returns `None`. Select [Self::Login] for consistent reads and writes
    /// in an ad-hoc or unsigned build.
    DataProtectionOrLogin,
}

/// Creates or replaces the secret under a service and account.
#[derive(Debug)]
pub struct SecureSet {
    pub service: Redacted<String>,
    pub account: Redacted<String>,
    pub secret: Redacted<Vec<u8>>,
    pub access: AccessPolicy,
}

/// Reads a secret, returning `None` when the entry is absent.
#[derive(Debug)]
pub struct SecureGet {
    pub service: Redacted<String>,
    pub account: Redacted<String>,
}

/// Deletes a secret and reports whether an entry existed.
#[derive(Debug)]
pub struct SecureDelete {
    pub service: Redacted<String>,
    pub account: Redacted<String>,
}

impl ModuleCall for SecureSet {
    const MODULE: ModuleId = ID;
    const METHOD: &'static str = "secure_set";
    const SENSITIVE: bool = true;
    type Output = ();
}

impl ModuleCall for SecureGet {
    const MODULE: ModuleId = ID;
    const METHOD: &'static str = "secure_get";
    const SENSITIVE: bool = true;
    type Output = Option<Redacted<Vec<u8>>>;
}

impl ModuleCall for SecureDelete {
    const MODULE: ModuleId = ID;
    const METHOD: &'static str = "secure_delete";
    const SENSITIVE: bool = true;
    type Output = bool;
}

/// Selects the secure store of the running platform.
pub fn module() -> impl OctaraModule {
    module_with_macos_keychain(MacOsKeychain::default())
}

/// Selects the secure store with an explicit macOS Keychain policy.
///
/// The policy applies only on macOS. iOS always uses the Data Protection Keychain.
/// [AccessPolicy] is enforced by the Data Protection Keychain.
pub fn module_with_macos_keychain(policy: MacOsKeychain) -> impl OctaraModule {
    SecureStore { entries: None, macos_keychain: policy }
}

/// Creates an isolated, in-memory secure store for deterministic tests.
pub fn mock() -> impl OctaraModule {
    SecureStore { entries: Some(Entries::new()), macos_keychain: MacOsKeychain::default() }
}

type Entries = BTreeMap<(String, String), Redacted<Vec<u8>>>;

struct SecureStore {
    entries: Option<Entries>,
    macos_keychain: MacOsKeychain,
}

impl OctaraModule for SecureStore {
    fn id(&self) -> ModuleId {
        ID
    }

    fn call(&mut self, ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        match cx.method() {
            SecureSet::METHOD => self.call_typed::<SecureSet>(ticket, request, cx),
            SecureGet::METHOD => self.call_typed::<SecureGet>(ticket, request, cx),
            SecureDelete::METHOD => self.call_typed::<SecureDelete>(ticket, request, cx),
            _ => {
                let _ = cx.reply_erased(Err(ModuleError::Unavailable));
            }
        }
    }
}

impl SecureStore {
    fn call_typed<C: StoreCall>(&mut self, ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        let result = (|| {
            let call = cx.downcast::<C>(request)?;
            let (service, account) = call.identity();
            if [service, account].iter().any(|part| part.is_empty() || part.contains('\0')) {
                return Err(ModuleError::InvalidArgs("service and account must be nonempty and contain no NULs".into()));
            }
            if let Some(entries) = &mut self.entries {
                return cx.reply::<C>(Ok(call.in_memory(entries)));
            }
            run_platform(call, ticket, cx, self.macos_keychain)
        })();
        if let Err(error) = result {
            let _ = cx.reply::<C>(Err(error));
        }
    }
}

fn run_platform<C: StoreCall>(
    call: C,
    ticket: CallTicket,
    cx: &mut ModuleCallCx<'_>,
    macos_keychain: MacOsKeychain,
) -> Result<(), ModuleError> {
    match cx.host_kind() {
        #[cfg(all(feature = "platform", any(target_os = "ios", target_os = "macos")))]
        octara::module::HostSurfaceKind::Ios | octara::module::HostSurfaceKind::MacOs => {
            cx.run_worker::<C>(ticket, octara::module::WorkerQos::Utility, move || call.apple(macos_keychain))
        }
        #[cfg(all(feature = "platform", target_os = "linux"))]
        octara::module::HostSurfaceKind::Linux => cx.run_async::<C, _>(ticket, |_| call.linux()),
        #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
        octara::module::HostSurfaceKind::Web => cx.run_async::<C, _>(ticket, |_| call.web()),
        _ => {
            let _ = (call, ticket, macos_keychain);
            Err(ModuleError::Unavailable)
        }
    }
}

trait StoreCall: ModuleCall<Output: Send> + Send + Sized {
    fn identity(&self) -> (&str, &str);
    fn in_memory(self, entries: &mut Entries) -> Self::Output;

    #[cfg(all(feature = "platform", any(target_os = "ios", target_os = "macos")))]
    fn apple(self, policy: MacOsKeychain) -> Result<Self::Output, ModuleError>;

    #[cfg(all(feature = "platform", target_os = "linux"))]
    async fn linux(self) -> Result<Self::Output, ModuleError>;

    #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
    async fn web(self) -> Result<Self::Output, ModuleError>;
}

impl StoreCall for SecureSet {
    fn identity(&self) -> (&str, &str) {
        lookup_identity(&self.service, &self.account)
    }

    fn in_memory(self, entries: &mut Entries) {
        entries.insert(owned_identity(self.service, self.account), self.secret);
    }

    #[cfg(all(feature = "platform", any(target_os = "ios", target_os = "macos")))]
    fn apple(self, policy: MacOsKeychain) -> Result<(), ModuleError> {
        apple::set(self, policy)
    }

    #[cfg(all(feature = "platform", target_os = "linux"))]
    async fn linux(self) -> Result<(), ModuleError> {
        linux::set(self).await
    }

    #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
    async fn web(self) -> Result<(), ModuleError> {
        web::set(self).await
    }
}

impl StoreCall for SecureGet {
    fn identity(&self) -> (&str, &str) {
        lookup_identity(&self.service, &self.account)
    }

    fn in_memory(self, entries: &mut Entries) -> Self::Output {
        entries.get(&owned_identity(self.service, self.account)).cloned()
    }

    #[cfg(all(feature = "platform", any(target_os = "ios", target_os = "macos")))]
    fn apple(self, policy: MacOsKeychain) -> Result<Self::Output, ModuleError> {
        apple::get(self, policy).map(|value| value.map(Redacted::new))
    }

    #[cfg(all(feature = "platform", target_os = "linux"))]
    async fn linux(self) -> Result<Self::Output, ModuleError> {
        linux::get(self).await.map(|value| value.map(Redacted::new))
    }

    #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
    async fn web(self) -> Result<Self::Output, ModuleError> {
        web::get(self).await.map(|value| value.map(Redacted::new))
    }
}

impl StoreCall for SecureDelete {
    fn identity(&self) -> (&str, &str) {
        lookup_identity(&self.service, &self.account)
    }

    fn in_memory(self, entries: &mut Entries) -> bool {
        entries.remove(&owned_identity(self.service, self.account)).is_some()
    }

    #[cfg(all(feature = "platform", any(target_os = "ios", target_os = "macos")))]
    fn apple(self, policy: MacOsKeychain) -> Result<bool, ModuleError> {
        apple::delete(self, policy)
    }

    #[cfg(all(feature = "platform", target_os = "linux"))]
    async fn linux(self) -> Result<bool, ModuleError> {
        linux::delete(self).await
    }

    #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
    async fn web(self) -> Result<bool, ModuleError> {
        web::delete(self).await
    }
}

fn lookup_identity<'a>(service: &'a Redacted<String>, account: &'a Redacted<String>) -> (&'a str, &'a str) {
    SensitiveCx::with("identify the secure store entry", |cx| (cx.expose(service).as_str(), cx.expose(account).as_str()))
}

fn owned_identity(service: Redacted<String>, account: Redacted<String>) -> (String, String) {
    SensitiveCx::with("store or look up the mock entry identity", |cx| (cx.into_inner(service), cx.into_inner(account)))
}
