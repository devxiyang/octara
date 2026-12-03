//! Local notification scheduling, permission, and push registration for Octara.
//!
//! Put an absolute URL under [DEEP_LINK_DATA_KEY] to route a tap through the
//! application's normal `on_open_url` handlers as well as [NotificationTapped].
//! Apple remote push requires the app's APNs signing entitlement. Set
//! `aps_environment` under `[modules."octara.notifications"]` in `octara.toml`
//! to have the module manifest contribute the entitlement when packaging.
//! On Linux and in a browser tab, delayed notifications require a running app.
//! Disable platform bindings with `default-features = false`.
//!
//! Browser notifications normally deliver taps directly to the page. A browser
//! that requires a service worker displays them through the app's active worker.
//! In its `notificationclick` handler, the app should focus or open its client
//! and send the following string with `Client.postMessage`:
//!
//! ```js
//! JSON.stringify({
//!   type: "octara.notification_tapped",
//!   notification: event.notification.data,
//!   action: event.action,
//! })
//! ```
//!
//! Module notifications have tags prefixed with `octara-notification:`.
//! An app-generated Web Push notification may use that prefix and supply
//! `notification.data` as a JSON string containing `{ id, data }` with
//! string-valued entries in `data`. The client must be controlled by the
//! worker that sends the message.

use std::any::Any;
use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use octara::module::{
    CallTicket, ModuleCall, ModuleCallCx, ModuleDispatcher, ModuleError, ModuleEvent, ModuleId, ModuleInstallCx, OctaraModule,
};
use octara::{SystemEvent, UrlPayload, UrlSource};
use serde::{Deserialize, Serialize};

pub use octara::module::PermissionStatus;

#[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios")))]
mod apple;
#[cfg(all(feature = "platform", target_os = "linux"))]
mod linux;
mod mock;
mod timer;
#[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
mod web;

pub use mock::{MockNotifications, mock};

pub const ID: ModuleId = ModuleId("octara.notifications");

/// A string-valued entry in [LocalNotification::data] and Apple push user info.
pub const DEEP_LINK_DATA_KEY: &str = "url";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalNotification {
    pub id: String,
    pub title: String,
    pub body: Option<String>,
    pub subtitle: Option<String>,
    pub badge: Option<u32>,
    pub sound: NotificationSound,
    pub thread_id: Option<String>,
    /// App-defined values echoed in [NotificationTapped].
    pub data: BTreeMap<String, String>,
    /// Relative to the host clock (virtual time in the mock).
    pub deliver_after: Option<Duration>,
}

impl LocalNotification {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            body: None,
            subtitle: None,
            badge: None,
            sound: NotificationSound::Default,
            thread_id: None,
            data: BTreeMap::new(),
            deliver_after: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationSound {
    #[default]
    Default,
    Silent,
}

pub struct RequestNotificationPermission;
pub struct GetNotificationPermission;
pub struct ScheduleNotification(pub LocalNotification);
pub struct CancelNotification {
    pub id: String,
}
pub struct CancelAllNotifications;
pub struct RegisterRemotePush;

#[derive(Clone, PartialEq, Eq)]
pub enum RemotePushToken {
    Apns(Vec<u8>),
    /// The browser's PushSubscription JSON, including endpoint and keys.
    WebPush(String),
    Mock(Vec<u8>),
}

impl fmt::Debug for RemotePushToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RemotePushToken(<redacted>)")
    }
}

macro_rules! notification_call {
    ($call:ty, $method:literal, $output:ty, $sensitive:literal) => {
        impl ModuleCall for $call {
            const MODULE: ModuleId = ID;
            const METHOD: &'static str = $method;
            const SENSITIVE: bool = $sensitive;
            type Output = $output;
        }
    };
}

notification_call!(RequestNotificationPermission, "request_permission", PermissionStatus, false);
notification_call!(GetNotificationPermission, "get_permission", PermissionStatus, false);
notification_call!(ScheduleNotification, "schedule", (), true);
notification_call!(CancelNotification, "cancel", (), false);
notification_call!(CancelAllNotifications, "cancel_all", (), false);
notification_call!(RegisterRemotePush, "register_remote_push", RemotePushToken, true);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationTapped {
    pub id: String,
    pub action_id: Option<String>,
    pub data: BTreeMap<String, String>,
}

impl ModuleEvent for NotificationTapped {
    const MODULE: ModuleId = ID;
    const EVENT: &'static str = "tapped";
    const SENSITIVE: bool = true;
}

fn emit_tap(dispatcher: &ModuleDispatcher, event: NotificationTapped) -> Result<(), ModuleError> {
    match event.data.get(DEEP_LINK_DATA_KEY).and_then(|url| UrlPayload::new(url.as_str(), UrlSource::Platform)) {
        Some(url) => dispatcher.emit_with_system(event, None, SystemEvent::OpenUrl(url)),
        None => dispatcher.emit(event),
    }
}

/// Selects the implementation for the current host.
pub fn module() -> Notifications {
    Notifications::default()
}

#[derive(Default)]
pub struct Notifications {
    backend: Platform,
    #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
    web_push_key: Option<Vec<u8>>,
}

impl Notifications {
    /// Configures the VAPID public key used to create a Web Push subscription.
    /// The application must register a service worker. Without this key, an
    /// existing subscription can still be returned.
    #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
    pub fn with_web_push_application_server_key(mut self, key: Vec<u8>) -> Self {
        self.web_push_key = Some(key);
        self
    }
}

#[derive(Default)]
enum Platform {
    #[default]
    Unavailable,
    #[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios")))]
    Apple(apple::Apple),
    #[cfg(all(feature = "platform", target_os = "linux"))]
    Linux(linux::Linux),
    #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
    Web(web::Web),
}

impl OctaraModule for Notifications {
    fn id(&self) -> ModuleId {
        ID
    }

    fn install(&mut self, _cx: &mut ModuleInstallCx<'_>) -> Result<(), ModuleError> {
        #[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios")))]
        if matches!(_cx.host_kind(), octara::module::HostSurfaceKind::MacOs | octara::module::HostSurfaceKind::Ios)
            && let Some(apple) = apple::Apple::new(_cx.dispatcher())
        {
            self.backend = Platform::Apple(apple);
        }
        #[cfg(all(feature = "platform", target_os = "linux"))]
        if _cx.host_kind() == octara::module::HostSurfaceKind::Linux {
            self.backend = Platform::Linux(linux::Linux::install(_cx));
        }
        #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
        if _cx.host_kind() == octara::module::HostSurfaceKind::Web
            && let Some(web) = web::Web::install(_cx, self.web_push_key.take())
        {
            self.backend = Platform::Web(web);
        }
        Ok(())
    }

    fn call(&mut self, _ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        let Some(call) = Call::decode(request, cx) else { return };
        match &mut self.backend {
            Platform::Unavailable => match call {
                Call::Permission(query) => query.reply(cx, PermissionStatus::Unavailable),
                _ => {
                    let _ = cx.reply_erased(Err(ModuleError::Unavailable));
                }
            },
            #[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios")))]
            Platform::Apple(backend) => backend.call(_ticket, call, cx),
            #[cfg(all(feature = "platform", target_os = "linux"))]
            Platform::Linux(backend) => backend.call(_ticket, call, cx),
            #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
            Platform::Web(backend) => backend.call(_ticket, call, cx),
        }
    }

    #[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios")))]
    fn on_lifecycle(&mut self, event: &octara::module::HostLifecycleEvent, cx: &mut octara::module::ModuleLifecycleCx<'_>) {
        if let Platform::Apple(backend) = &mut self.backend
            && let octara::module::HostLifecycleEvent::RemoteNotificationsRegistered(registration) = event
        {
            backend.push_registered(registration, &cx.dispatcher());
        }
    }

    fn cancel(&mut self, _ticket: CallTicket) {
        match &mut self.backend {
            #[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios")))]
            Platform::Apple(backend) => backend.cancel(_ticket),
            #[cfg(all(feature = "platform", target_os = "linux"))]
            Platform::Linux(backend) => backend.cancel(_ticket),
            #[cfg(all(feature = "platform", target_arch = "wasm32", target_os = "unknown"))]
            Platform::Web(backend) => backend.cancel(_ticket),
            Platform::Unavailable => {}
        }
    }

    fn shutdown(&mut self) {
        self.backend = Platform::Unavailable;
    }
}

enum Call {
    Permission(PermissionQuery),
    Schedule(LocalNotification),
    Cancel(String),
    CancelAll,
    RemotePush,
}

impl Call {
    fn decode(request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) -> Option<Self> {
        let call = match cx.method() {
            RequestNotificationPermission::METHOD => {
                cx.downcast::<RequestNotificationPermission>(request).map(|_| Self::Permission(PermissionQuery::Request))
            }
            GetNotificationPermission::METHOD => {
                cx.downcast::<GetNotificationPermission>(request).map(|_| Self::Permission(PermissionQuery::Get))
            }
            ScheduleNotification::METHOD => cx.downcast::<ScheduleNotification>(request).and_then(|value| {
                validate_id(&value.0.id)?;
                Ok(Self::Schedule(value.0))
            }),
            CancelNotification::METHOD => cx.downcast::<CancelNotification>(request).and_then(|value| {
                validate_id(&value.id)?;
                Ok(Self::Cancel(value.id))
            }),
            CancelAllNotifications::METHOD => cx.downcast::<CancelAllNotifications>(request).map(|_| Self::CancelAll),
            RegisterRemotePush::METHOD => cx.downcast::<RegisterRemotePush>(request).map(|_| Self::RemotePush),
            _ => Err(ModuleError::Unavailable),
        };
        match call {
            Ok(call) => Some(call),
            Err(error) => {
                let _ = cx.reply_erased(Err(error));
                None
            }
        }
    }
}

fn validate_id(id: &str) -> Result<(), ModuleError> {
    if id.trim().is_empty() || id.contains('\0') {
        return Err(ModuleError::InvalidArgs("a notification requires a nonempty identifier without NUL".into()));
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum PermissionQuery {
    Get,
    Request,
}

impl PermissionQuery {
    fn reply(self, cx: &mut ModuleCallCx<'_>, status: PermissionStatus) {
        let _ = match self {
            Self::Get => cx.reply::<GetNotificationPermission>(Ok(status)),
            Self::Request => cx.reply::<RequestNotificationPermission>(Ok(status)),
        };
    }

    #[cfg(all(feature = "platform", any(target_os = "macos", target_os = "ios", target_os = "linux")))]
    fn resolve(self, dispatcher: &ModuleDispatcher, ticket: CallTicket, status: Result<PermissionStatus, ModuleError>) {
        let _ = match self {
            Self::Get => dispatcher.resolve::<GetNotificationPermission>(ticket, status),
            Self::Request => dispatcher.resolve::<RequestNotificationPermission>(ticket, status),
        };
    }
}
