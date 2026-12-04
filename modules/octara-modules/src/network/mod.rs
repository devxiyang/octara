//! Reactive network connectivity for Octara.
//!
//! Register [module] and read [NetworkHandle::status] from the root context.
//! Connectivity describes the platform's network path. It does not probe servers
//! or imply that a particular endpoint is reachable. Linux uses the current
//! default route or an active interface, and treats cellular links as expensive.
//! On the Web, connection details depend on the browser.

use std::any::Any;
use std::sync::{Arc, Mutex};

use octara::ReadSignal;
use octara::module::{
    CallTicket, ModuleCall, ModuleCallCx, ModuleDispatcher, ModuleError, ModuleEvent, ModuleId, ModuleInstallCx, OctaraModule,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios")))]
mod apple;
#[cfg(all(feature = "platform", target_os = "linux"))]
mod linux;
#[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
mod web;

pub const ID: ModuleId = ModuleId("octara.network");

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkKind {
    Wifi,
    Cellular,
    Ethernet,
    Other,
    #[default]
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkStatus {
    pub online: bool,
    pub kind: NetworkKind,
    pub expensive: bool,
    pub constrained: bool,
}

#[derive(Clone, Copy)]
pub struct NetworkHandle(ReadSignal<NetworkStatus>);

impl NetworkHandle {
    pub fn status(self) -> ReadSignal<NetworkStatus> {
        self.0
    }
}

/// Returns the latest network status delivered to the app.
pub struct GetNetworkStatus;

impl ModuleCall for GetNetworkStatus {
    const MODULE: ModuleId = ID;
    const METHOD: &'static str = "get_network_status";
    type Output = NetworkStatus;

    fn inspect_output(value: &Self::Output) -> Option<Value> {
        serde_json::to_value(value).ok()
    }
}

/// Reports a change to the platform's network status in the cycle that updates
/// the module's status signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkStatusChanged(pub NetworkStatus);

impl ModuleEvent for NetworkStatusChanged {
    const MODULE: ModuleId = ID;
    const EVENT: &'static str = "network_status_changed";

    fn inspect_payload(&self) -> Option<Value> {
        serde_json::to_value(self.0).ok()
    }
}

#[derive(Clone, Default)]
struct Feed(Arc<Mutex<FeedState>>);

#[derive(Default)]
struct FeedState {
    published: NetworkStatus,
    current: NetworkStatus,
    dispatcher: Option<ModuleDispatcher>,
    closed: bool,
}

impl Feed {
    fn install(&self, cx: &mut ModuleInstallCx<'_>) {
        let initial = {
            let mut state = self.0.lock().unwrap();
            state.dispatcher = Some(cx.dispatcher());
            state.current
        };
        let build = cx.build();
        let signal = build.signal(initial);
        build.provide_env::<NetworkHandleKey>(NetworkHandle(signal.read_only()));
        let feed = self.clone();
        build.on_module_event::<NetworkStatusChanged>(move |w, event| {
            feed.0.lock().unwrap().current = event.0;
            w.set(signal, event.0);
        });
    }

    fn publish(&self, status: NetworkStatus) -> Result<(), ModuleError> {
        let mut state = self.0.lock().unwrap();
        if state.closed {
            return Err(ModuleError::Cancelled);
        }
        if state.published == status {
            return Ok(());
        }
        if let Some(dispatcher) = &state.dispatcher {
            dispatcher.emit(NetworkStatusChanged(status))?;
        } else {
            state.current = status;
        }
        state.published = status;
        Ok(())
    }

    fn reply(&self, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>, available: bool) {
        match cx.downcast::<GetNetworkStatus>(request) {
            Ok(_) => {
                let result = if available { Ok(self.0.lock().unwrap().current) } else { Err(ModuleError::Unavailable) };
                let _ = cx.reply::<GetNetworkStatus>(result);
            }
            Err(error) => {
                let _ = cx.reply_erased(Err(error));
            }
        }
    }

    fn close(&self) {
        let mut state = self.0.lock().unwrap();
        state.closed = true;
        state.dispatcher = None;
    }
}

/// Installs the network monitor for the active host.
pub fn module() -> impl OctaraModule {
    PlatformNetwork::default()
}

/// Creates a pure Rust monitor. Use [MockNetwork::control] before installing it
/// to publish deterministic status updates from a test.
pub fn mock() -> MockNetwork {
    MockNetwork::default()
}

#[derive(Default)]
pub struct MockNetwork {
    feed: Feed,
}

impl MockNetwork {
    pub fn control(&self) -> MockNetworkControl {
        MockNetworkControl(self.feed.clone())
    }

    pub fn set_status(&self, status: NetworkStatus) -> Result<(), ModuleError> {
        self.feed.publish(status)
    }
}

/// A handle for advancing a deterministic network simulation. Set the initial
/// status before launch or enqueue later changes for the next cycle.
#[derive(Clone)]
pub struct MockNetworkControl(Feed);

impl MockNetworkControl {
    pub fn set_status(&self, status: NetworkStatus) -> Result<(), ModuleError> {
        self.0.publish(status)
    }
}

impl Drop for MockNetwork {
    fn drop(&mut self) {
        self.feed.close();
    }
}

impl OctaraModule for MockNetwork {
    fn id(&self) -> ModuleId {
        ID
    }

    fn install(&mut self, cx: &mut ModuleInstallCx<'_>) -> Result<(), ModuleError> {
        self.feed.install(cx);
        Ok(())
    }

    fn call(&mut self, _ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        self.feed.reply(request, cx, true);
    }

    fn shutdown(&mut self) {
        self.feed.close();
    }
}

#[derive(Default)]
struct PlatformNetwork {
    feed: Feed,
    available: bool,
    #[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios")))]
    apple: Option<apple::Monitor>,
    #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
    web: Option<web::Monitor>,
}

impl OctaraModule for PlatformNetwork {
    fn id(&self) -> ModuleId {
        ID
    }

    fn install(&mut self, cx: &mut ModuleInstallCx<'_>) -> Result<(), ModuleError> {
        #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
        if cx.host_kind() == octara::module::HostSurfaceKind::Web {
            self.web = web::Monitor::start(self.feed.clone());
            self.available = self.web.is_some();
        }
        self.feed.install(cx);
        #[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios")))]
        if matches!(cx.host_kind(), octara::module::HostSurfaceKind::MacOs | octara::module::HostSurfaceKind::Ios) {
            self.apple = apple::Monitor::start(self.feed.clone());
            self.available = self.apple.is_some();
        }
        #[cfg(all(feature = "platform", target_os = "linux"))]
        if cx.host_kind() == octara::module::HostSurfaceKind::Linux {
            linux::monitor(cx.build(), self.feed.clone());
            self.available = true;
        }
        Ok(())
    }

    fn call(&mut self, _ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        self.feed.reply(request, cx, self.available);
    }

    fn shutdown(&mut self) {
        self.feed.close();
        #[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios")))]
        drop(self.apple.take());
        #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
        drop(self.web.take());
    }
}

pub struct NetworkHandleKey;
impl octara::EnvKey for NetworkHandleKey {
    type Value = NetworkHandle;
}
