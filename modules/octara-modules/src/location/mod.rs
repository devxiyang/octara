//! Foreground location permission, one-shot fixes, and reactive updates.
//!
//! Register [module] and request [RequestLocationPermission] before reading or
//! watching positions. Call [GetLocationPermission] to refresh platform status.
//! Start [WatchLocation] in the scope that needs live positions and get the
//! [LocationHandle] from the app context to read the latest update. A watch
//! stops when its scope retires, access is lost, or the app calls
//! [StopLocationUpdates].
//!
//! For Apple packaging, set `location_usage_description` under
//! `[modules."octara.location"]` in `octara.toml`. On Linux, configure an
//! installed desktop entry with [Location::with_desktop_id] for GeoClue2.
//! Browser and GeoClue2 permission prompts may start a location provider.
//!
//! Calls and events redact their payloads from inspection and replay. Use
//! [mock] with `default-features = false` for a pure Rust headless dependency.

use std::{
    any::Any,
    future::{Future, poll_fn},
    pin::pin,
    task::Poll,
    time::Duration,
};

pub use octara::module::PermissionStatus;
use octara::module::{CallTicket, ModuleCall, ModuleCallCx, ModuleError, ModuleEvent, ModuleId, ModuleInstallCx, OctaraModule};
use octara::{ReadSignal, Redacted, SensitiveCx};

#[cfg(all(feature = "platform", any(target_os = "ios", target_os = "macos")))]
mod apple;
#[cfg(all(feature = "platform", target_os = "linux"))]
mod linux;
mod state;
#[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
mod web;

use state::Feed;
pub use state::LocationHandleKey;

pub const ID: ModuleId = ModuleId("octara.location");
const FIX_TIMEOUT: Duration = Duration::from_secs(30);
const PERMISSION_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DesiredAccuracy {
    /// Prefer a lower-power source if one is available.
    #[default]
    Approximate,
    /// Ask the platform for its best available precision.
    Precise,
}

/// A privacy-wrapped location fix.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
#[serde(transparent)]
pub struct Position(Redacted<Coordinates>);

/// Position in degrees with horizontal accuracy in meters and a Unix timestamp in seconds.
#[derive(Clone, Copy, PartialEq)]
pub struct Coordinates {
    pub latitude: f64,
    pub longitude: f64,
    pub horizontal_accuracy_meters: f64,
    pub unix_time_seconds: f64,
}

impl Position {
    pub const fn new(coordinates: Coordinates) -> Self {
        Self(Redacted::new(coordinates))
    }

    pub fn coordinates(&self, sensitive: &SensitiveCx) -> &Coordinates {
        sensitive.expose(&self.0)
    }

    fn is_valid(self) -> bool {
        SensitiveCx::with("validate coordinates received from the location provider", |cx| {
            let position = self.coordinates(cx);
            (-90.0..=90.0).contains(&position.latitude)
                && (-180.0..=180.0).contains(&position.longitude)
                && position.horizontal_accuracy_meters.is_finite()
                && position.horizontal_accuracy_meters >= 0.0
                && position.unix_time_seconds.is_finite()
        })
    }
}

/// The observed permission and latest position from an active watch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocationState {
    pub permission: PermissionStatus,
    pub position: Option<Position>,
}

#[derive(Clone, Copy)]
pub struct LocationHandle(ReadSignal<LocationState>);

impl LocationHandle {
    pub fn state(self) -> ReadSignal<LocationState> {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocationChanged(pub LocationState);

impl ModuleEvent for LocationChanged {
    const MODULE: ModuleId = ID;
    const EVENT: &'static str = "location_changed";
    const SENSITIVE: bool = true;
}

pub struct GetLocationPermission;
pub struct RequestLocationPermission;
#[derive(Default)]
pub struct GetCurrentLocation {
    pub accuracy: DesiredAccuracy,
}
/// Streams positions while this call remains pending. Only one watch can run at a time.
#[derive(Default)]
pub struct WatchLocation {
    pub accuracy: DesiredAccuracy,
}
pub struct StopLocationUpdates;

impl ModuleCall for GetLocationPermission {
    const MODULE: ModuleId = ID;
    const METHOD: &'static str = "get_location_permission";
    const SENSITIVE: bool = true;
    type Output = PermissionStatus;
}
impl ModuleCall for RequestLocationPermission {
    const MODULE: ModuleId = ID;
    const METHOD: &'static str = "request_location_permission";
    const SENSITIVE: bool = true;
    type Output = PermissionStatus;
}
impl ModuleCall for GetCurrentLocation {
    const MODULE: ModuleId = ID;
    const METHOD: &'static str = "get_current_location";
    const SENSITIVE: bool = true;
    type Output = Position;
}
impl ModuleCall for WatchLocation {
    const MODULE: ModuleId = ID;
    const METHOD: &'static str = "watch_location";
    const SENSITIVE: bool = true;
    type Output = ();
}
impl ModuleCall for StopLocationUpdates {
    const MODULE: ModuleId = ID;
    const METHOD: &'static str = "stop_location_updates";
    const SENSITIVE: bool = true;
    type Output = ();
}

/// Installs location services for the running platform.
pub fn module() -> Location {
    Location { feed: Feed::new(PermissionStatus::Unavailable), desktop_id: None, mock_response: None }
}

/// Creates a pure Rust simulation. The first permission request grants access.
pub fn mock() -> Location {
    Location { feed: Feed::new(PermissionStatus::NotDetermined), desktop_id: None, mock_response: Some(PermissionStatus::Granted) }
}

pub struct Location {
    feed: Feed,
    desktop_id: Option<String>,
    mock_response: Option<PermissionStatus>,
}

impl Location {
    /// Supplies the Linux desktop entry ID, without its `.desktop` suffix.
    /// By default the module uses the current executable's file stem.
    pub fn with_desktop_id(mut self, desktop_id: impl Into<String>) -> Self {
        self.desktop_id = Some(desktop_id.into());
        self
    }

    /// Changes the mock's answer to a permission prompt.
    pub fn with_mock_permission_response(mut self, permission: PermissionStatus) -> Self {
        if self.mock_response.is_some() {
            self.mock_response = Some(permission);
        }
        self
    }

    /// Provides a controller when this is a mock location module.
    pub fn mock_control(&self) -> Option<MockLocationControl> {
        self.mock_response.map(|_| MockLocationControl(self.feed.clone()))
    }
}

#[derive(Clone)]
pub struct MockLocationControl(Feed);

impl MockLocationControl {
    /// Updates the position returned by one-shot requests and any active watch.
    pub fn set_position(&self, position: Position) -> Result<(), ModuleError> {
        self.0.set_mock_position(position)
    }

    /// Simulates a permission change in system settings.
    pub fn set_permission(&self, permission: PermissionStatus) -> Result<(), ModuleError> {
        self.0.set_permission(permission)
    }
}

impl OctaraModule for Location {
    fn id(&self) -> ModuleId {
        ID
    }

    fn install(&mut self, cx: &mut ModuleInstallCx<'_>) -> Result<(), ModuleError> {
        if self.mock_response.is_none() {
            self.feed.set_permission(Backend::for_host(cx.host_kind(), self.desktop_id.as_deref()).initial_permission())?;
        }
        self.feed.install(cx);
        Ok(())
    }

    fn call(&mut self, ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        if let Err(error) = self.call_inner(ticket, request, cx) {
            let _ = cx.reply_erased(Err(error));
        }
    }

    fn shutdown(&mut self) {
        self.feed.close();
    }
}

impl Location {
    fn call_inner(&self, ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) -> Result<(), ModuleError> {
        let backend = match self.mock_response {
            Some(response) => Backend::Mock(response),
            None => Backend::for_host(cx.host_kind(), self.desktop_id.as_deref()),
        };
        let feed = self.feed.clone();
        match cx.method() {
            GetLocationPermission::METHOD => {
                cx.downcast::<GetLocationPermission>(request)?;
                if matches!(backend, Backend::Mock(_) | Backend::Unavailable) {
                    return cx.reply::<GetLocationPermission>(Ok(feed.permission()));
                }
                let permission = feed.permission_operation()?;
                cx.run_async::<GetLocationPermission, _>(ticket, move |task| async move {
                    let status = first_ready(backend.permission(feed.permission(), false), async {
                        task.sleep(FIX_TIMEOUT).await;
                        Err(ModuleError::Failed("location permission query timed out".into()))
                    })
                    .await?;
                    permission.complete(status)
                })
            }
            RequestLocationPermission::METHOD => {
                cx.downcast::<RequestLocationPermission>(request)?;
                if let Backend::Mock(response) = backend {
                    let current = feed.permission();
                    let status = if current == PermissionStatus::NotDetermined { response } else { current };
                    feed.set_permission(status)?;
                    return cx.reply::<RequestLocationPermission>(Ok(status));
                }
                if matches!(backend, Backend::Unavailable) {
                    return cx.reply::<RequestLocationPermission>(Ok(PermissionStatus::Unavailable));
                }
                let permission = feed.permission_operation()?;
                cx.run_async::<RequestLocationPermission, _>(ticket, move |task| async move {
                    let status = first_ready(backend.permission(feed.permission(), true), async {
                        task.sleep(PERMISSION_TIMEOUT).await;
                        Err(ModuleError::Failed("location permission request timed out".into()))
                    })
                    .await?;
                    permission.complete(status)
                })
            }
            GetCurrentLocation::METHOD => {
                let call = cx.downcast::<GetCurrentLocation>(request)?;
                let permission_revision = feed.authorized_revision()?;
                if matches!(backend, Backend::Mock(_)) {
                    return cx.reply::<GetCurrentLocation>(feed.mock_position());
                }
                cx.run_async::<GetCurrentLocation, _>(ticket, move |task| async move {
                    let result = first_ready(backend.position(call.accuracy), async {
                        task.sleep(FIX_TIMEOUT).await;
                        Err(ModuleError::Failed("location fix timed out".into()))
                    })
                    .await;
                    feed.complete_position(permission_revision, result)
                })
            }
            WatchLocation::METHOD => {
                let call = cx.downcast::<WatchLocation>(request)?;
                let (watch, mut stop) = feed.start_watch(ticket, matches!(backend, Backend::Mock(_)))?;
                cx.run_async::<WatchLocation, _>(ticket, move |_| async move {
                    first_ready(async { stop.recv().await.unwrap_or(Err(ModuleError::Cancelled)) }, async {
                        let result = backend.watch(call.accuracy, &watch).await;
                        watch.record_result(&result);
                        result
                    })
                    .await
                })
            }
            StopLocationUpdates::METHOD => {
                cx.downcast::<StopLocationUpdates>(request)?;
                feed.stop_watch()?;
                cx.reply::<StopLocationUpdates>(Ok(()))
            }
            _ => Err(ModuleError::Unavailable),
        }
    }
}

enum Backend {
    Mock(PermissionStatus),
    Unavailable,
    #[cfg(all(feature = "platform", any(target_os = "ios", target_os = "macos")))]
    Apple,
    #[cfg(all(feature = "platform", target_os = "linux"))]
    Linux(String),
    #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
    Web,
}

impl Backend {
    fn for_host(host: octara::module::HostSurfaceKind, desktop_id: Option<&str>) -> Self {
        match host {
            #[cfg(all(feature = "platform", any(target_os = "ios", target_os = "macos")))]
            octara::module::HostSurfaceKind::Ios | octara::module::HostSurfaceKind::MacOs => Self::Apple,
            #[cfg(all(feature = "platform", target_os = "linux"))]
            octara::module::HostSurfaceKind::Linux => linux::desktop_id(desktop_id).map_or(Self::Unavailable, Self::Linux),
            #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
            octara::module::HostSurfaceKind::Web => Self::Web,
            _ => {
                let _ = desktop_id;
                Self::Unavailable
            }
        }
    }

    fn initial_permission(&self) -> PermissionStatus {
        match self {
            #[cfg(all(feature = "platform", any(target_os = "ios", target_os = "macos")))]
            Self::Apple => apple::status(),
            Self::Unavailable => PermissionStatus::Unavailable,
            _ => PermissionStatus::NotDetermined,
        }
    }

    async fn permission(&self, current: PermissionStatus, request: bool) -> Result<PermissionStatus, ModuleError> {
        match self {
            #[cfg(all(feature = "platform", any(target_os = "ios", target_os = "macos")))]
            Self::Apple => apple::permission(request).await,
            #[cfg(all(feature = "platform", target_os = "linux"))]
            Self::Linux(desktop_id) => linux::permission(desktop_id, current, request).await,
            #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
            Self::Web => web::permission(current, request).await,
            _ => {
                let _ = (current, request);
                Ok(PermissionStatus::Unavailable)
            }
        }
    }

    async fn position(&self, accuracy: DesiredAccuracy) -> Result<Position, ModuleError> {
        let result = match self {
            #[cfg(all(feature = "platform", any(target_os = "ios", target_os = "macos")))]
            Self::Apple => apple::position(accuracy).await,
            #[cfg(all(feature = "platform", target_os = "linux"))]
            Self::Linux(desktop_id) => linux::position(desktop_id, accuracy).await,
            #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
            Self::Web => web::position(accuracy).await,
            _ => {
                let _ = accuracy;
                Err(ModuleError::Unavailable)
            }
        };
        result.and_then(|position: Position| {
            position.is_valid().then_some(position).ok_or_else(|| ModuleError::Failed("location provider returned an invalid fix".into()))
        })
    }

    async fn watch(&self, accuracy: DesiredAccuracy, watch: &state::Watch) -> Result<(), ModuleError> {
        match self {
            #[cfg(all(feature = "platform", any(target_os = "ios", target_os = "macos")))]
            Self::Apple => apple::watch(accuracy, watch).await,
            #[cfg(all(feature = "platform", target_os = "linux"))]
            Self::Linux(desktop_id) => linux::watch(desktop_id, accuracy, watch).await,
            #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
            Self::Web => web::watch(accuracy, watch).await,
            Self::Mock(_) => std::future::pending().await,
            Self::Unavailable => {
                let _ = (accuracy, watch);
                Err(ModuleError::Unavailable)
            }
        }
    }
}

async fn first_ready<T>(first: impl Future<Output = T>, second: impl Future<Output = T>) -> T {
    let mut first = pin!(first);
    let mut second = pin!(second);
    poll_fn(|cx| match first.as_mut().poll(cx) {
        Poll::Ready(value) => Poll::Ready(value),
        Poll::Pending => second.as_mut().poll(cx),
    })
    .await
}
