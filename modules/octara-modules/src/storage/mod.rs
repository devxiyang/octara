//! Application paths, atomic key-value storage, and restart state persistence.
//!
//! Install [module] in an application or share a [mock] across deterministic
//! app restarts. Values are stored as bytes and kept out of module observations.
//! Use the secure store for credentials that require encryption at rest.

use std::any::Any;
use std::path::PathBuf;

use octara::module::{CallTicket, ModuleCall, ModuleCallCx, ModuleError, ModuleId, OctaraModule};
use octara::{RestartState, TaskCx, WriteCx};
use serde::{Deserialize, Serialize};

mod memory;
#[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios", target_os = "linux")))]
mod native;
#[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
mod web;

pub use memory::MockStorage;

pub const ID: ModuleId = ModuleId("octara.storage");

/// Reserved key in the namespace passed to the restart state helpers.
pub const RESTART_STATE_KEY: &str = "octara.restart_state";

type Result<T> = std::result::Result<T, ModuleError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageDir {
    AppData,
    Cache,
    Temp,
    Documents,
}

/// Resolves a directory without creating it. Web returns `None`.
pub struct ResolveDir(pub StorageDir);

pub struct KvGet {
    pub namespace: String,
    pub key: String,
}

pub struct KvSet {
    pub namespace: String,
    pub key: String,
    pub value: Vec<u8>,
}

/// Deletes one key and reports whether it existed.
pub struct KvDelete {
    pub namespace: String,
    pub key: String,
}

/// Lists the keys in a namespace in ascending Rust string order.
pub struct KvKeys {
    pub namespace: String,
    pub prefix: Option<String>,
}

pub struct KvClear {
    pub namespace: String,
}

/// Uses the host filesystem on Apple and Linux and IndexedDB on Web.
/// Native data and cache paths use the bundle ID or executable name.
pub fn module() -> impl OctaraModule {
    Storage
}

/// Creates an empty in-memory store. Clones share values across app launches.
pub fn mock() -> MockStorage {
    MockStorage::default()
}

/// Queues a restart state write in the given namespace.
/// Use [save_restart_state_with] to observe the persistence result.
pub fn save_restart_state(w: &mut WriteCx<'_>, namespace: impl Into<String>, state: &RestartState) -> Result<CallTicket> {
    save_restart_state_with(w, namespace, state, |_, _| {})
}

/// Queues a restart state write and calls `complete` in the owning scope.
pub fn save_restart_state_with(
    w: &mut WriteCx<'_>,
    namespace: impl Into<String>,
    state: &RestartState,
    complete: impl FnOnce(&mut WriteCx<'_>, Result<()>) + 'static,
) -> Result<CallTicket> {
    let value = serde_json::to_vec(state).map_err(|_| ModuleError::Failed("could not encode restart state".into()))?;
    Ok(w.call_module(KvSet { namespace: namespace.into(), key: RESTART_STATE_KEY.into(), value }, complete))
}

/// Loads previously saved state. Pass it to `AppDefinition::launch` when
/// launching a replacement app, or import it before building persisted signals.
pub async fn load_restart_state(task: &TaskCx, namespace: impl Into<String>) -> Result<Option<RestartState>> {
    task.call_module(KvGet { namespace: namespace.into(), key: RESTART_STATE_KEY.into() })
        .await?
        .map(|value| serde_json::from_slice(&value).map_err(|_| ModuleError::Failed("could not decode restart state".into())))
        .transpose()
}

struct Storage;

trait Operation: ModuleCall<Output: Send> + Send + Sized {
    fn memory(self, store: &MockStorage) -> Result<Self::Output>;

    #[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios", target_os = "linux")))]
    fn native(self) -> Result<Self::Output>;

    #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
    async fn web(self) -> Result<Self::Output>;
}

macro_rules! calls {
    ($($call:ident => ($method:literal, $output:ty, $sensitive:literal, $operation:ident)),+ $(,)?) => {
        $(
            impl ModuleCall for $call {
                const MODULE: ModuleId = ID;
                const METHOD: &'static str = $method;
                const SENSITIVE: bool = $sensitive;
                type Output = $output;
            }

            impl Operation for $call {
                fn memory(self, store: &MockStorage) -> Result<Self::Output> {
                    store.$operation(self)
                }

                #[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios", target_os = "linux")))]
                fn native(self) -> Result<Self::Output> {
                    native::$operation(self)
                }

                #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
                async fn web(self) -> Result<Self::Output> {
                    web::$operation(self).await
                }
            }
        )+

        fn dispatch(store: Option<&MockStorage>, ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
            match cx.method() {
                $($method => call::<$call>(store, ticket, request, cx),)+
                _ => { let _ = cx.reply_erased(Err(ModuleError::InvalidArgs("unknown storage call".into()))); }
            }
        }
    };
}

calls! {
    ResolveDir => ("resolve_dir", Option<PathBuf>, false, resolve_dir),
    KvGet => ("kv_get", Option<Vec<u8>>, true, get),
    KvSet => ("kv_set", (), true, set),
    KvDelete => ("kv_delete", bool, true, delete),
    KvKeys => ("kv_keys", Vec<String>, true, keys),
    KvClear => ("kv_clear", (), true, clear),
}

impl OctaraModule for Storage {
    fn id(&self) -> ModuleId {
        ID
    }

    fn call(&mut self, ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        dispatch(None, ticket, request, cx);
    }
}

impl OctaraModule for MockStorage {
    fn id(&self) -> ModuleId {
        ID
    }

    fn call(&mut self, ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        dispatch(Some(self), ticket, request, cx);
    }
}

fn call<C: Operation>(store: Option<&MockStorage>, _ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
    let request = match cx.downcast::<C>(request) {
        Ok(request) => request,
        Err(error) => {
            let _ = cx.reply_erased(Err(error));
            return;
        }
    };
    if let Some(store) = store {
        let _ = cx.reply::<C>(request.memory(store));
        return;
    }
    #[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios", target_os = "linux")))]
    if cx.host_kind() == native::HOST {
        if let Err(error) = cx.run_worker::<C>(_ticket, octara::module::WorkerQos::Utility, move || request.native()) {
            let _ = cx.reply::<C>(Err(error));
        }
        return;
    }
    #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
    if cx.host_kind() == octara::module::HostSurfaceKind::Web {
        if let Err(error) = cx.run_async::<C, _>(_ticket, |_| request.web()) {
            let _ = cx.reply::<C>(Err(error));
        }
        return;
    }
    let _ = cx.reply::<C>(Err(ModuleError::Unavailable));
}
