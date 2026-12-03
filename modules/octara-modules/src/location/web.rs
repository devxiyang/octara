use js_sys::{Function, Object, Reflect};
use octara::module::ModuleError;
use octara::{Receiver, Sender, channel};
use wasm_bindgen::{JsCast, closure::Closure};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    Geolocation, Navigator, PermissionState, PermissionStatus as BrowserPermission, Position as BrowserPosition, PositionError,
    PositionOptions,
};

use crate::location::{Coordinates, DesiredAccuracy, PermissionStatus, Position, state::Watch};

fn navigator() -> Result<Navigator, ModuleError> {
    let window = web_sys::window().filter(web_sys::Window::is_secure_context).ok_or(ModuleError::Unavailable)?;
    Ok(window.navigator())
}

fn geolocation(navigator: &Navigator) -> Result<Geolocation, ModuleError> {
    navigator.geolocation().ok().filter(|geo| !geo.is_undefined()).ok_or(ModuleError::Unavailable)
}

async fn query(navigator: &Navigator) -> Option<BrowserPermission> {
    let descriptor = Object::new();
    Reflect::set(&descriptor, &"name".into(), &"geolocation".into()).ok()?;
    let promise = navigator.permissions().ok()?.query(&descriptor).ok()?;
    JsFuture::from(promise).await.ok()?.dyn_into().ok()
}

fn permission_status(status: &BrowserPermission) -> PermissionStatus {
    match status.state() {
        PermissionState::Granted => PermissionStatus::Granted,
        PermissionState::Denied => PermissionStatus::Denied,
        PermissionState::Prompt => PermissionStatus::NotDetermined,
        _ => PermissionStatus::Unavailable,
    }
}

pub(crate) async fn permission(current: PermissionStatus, request: bool) -> Result<PermissionStatus, ModuleError> {
    let Ok(navigator) = navigator() else { return Ok(PermissionStatus::Unavailable) };
    let Ok(geolocation) = geolocation(&navigator) else { return Ok(PermissionStatus::Unavailable) };
    let status = match query(&navigator).await {
        Some(status) => permission_status(&status),
        None if request && current != PermissionStatus::Granted => PermissionStatus::NotDetermined,
        None => current,
    };
    if !request || status != PermissionStatus::NotDetermined {
        return Ok(status);
    }

    // The browser prompts before attempting a fix. A zero timeout avoids
    // collecting a new fix solely to request permission.
    let mut session = Session::start(geolocation, DesiredAccuracy::Approximate, Some(0), None)?;
    match session.next().await? {
        Event::Position(_) | Event::TemporaryFailure => Ok(PermissionStatus::Granted),
        Event::Permission(status) => Ok(status),
    }
}

pub(crate) async fn position(accuracy: DesiredAccuracy) -> Result<Position, ModuleError> {
    let geo = geolocation(&navigator()?)?;
    let mut session = Session::start(geo, accuracy, Some(30_000), None)?;
    match session.next().await? {
        Event::Position(position) => Ok(position),
        Event::Permission(_) => Err(ModuleError::PermissionDenied),
        Event::TemporaryFailure => Err(ModuleError::Failed("browser could not determine a position".into())),
    }
}

pub(crate) async fn watch(accuracy: DesiredAccuracy, watch: &Watch) -> Result<(), ModuleError> {
    let navigator = navigator()?;
    let geo = geolocation(&navigator)?;
    let permission = query(&navigator).await;
    if let Some(status) = &permission {
        watch.observe_permission(permission_status(status))?;
    }
    let mut session = Session::start(geo, accuracy, None, permission)?;
    loop {
        match session.next().await? {
            Event::Position(position) => watch.publish(position)?,
            Event::Permission(status) => watch.observe_permission(status)?,
            Event::TemporaryFailure => {}
        }
    }
}

enum Event {
    Position(Position),
    Permission(PermissionStatus),
    TemporaryFailure,
}

struct Session {
    geolocation: Geolocation,
    id: i32,
    _position: Closure<dyn FnMut(BrowserPosition)>,
    _error: Closure<dyn FnMut(PositionError)>,
    _permission: Option<PermissionMonitor>,
    events: Receiver<Event>,
}

impl Session {
    fn start(
        geolocation: Geolocation,
        accuracy: DesiredAccuracy,
        timeout_ms: Option<u32>,
        permission: Option<BrowserPermission>,
    ) -> Result<Self, ModuleError> {
        let options = PositionOptions::new();
        options.set_enable_high_accuracy(accuracy == DesiredAccuracy::Precise);
        if let Some(timeout_ms) = timeout_ms {
            options.set_timeout(timeout_ms);
        }
        let (sender, events) = channel();
        let positions = sender.clone();
        let position = Closure::<dyn FnMut(BrowserPosition)>::new(move |position: BrowserPosition| {
            let coords = position.coords();
            let _ = positions.send(Event::Position(Position::new(Coordinates {
                latitude: coords.latitude(),
                longitude: coords.longitude(),
                horizontal_accuracy_meters: coords.accuracy(),
                unix_time_seconds: position.timestamp() / 1_000.0,
            })));
        });
        let permission = permission.map(|permission| PermissionMonitor::new(permission, sender.clone()));
        let error = Closure::<dyn FnMut(PositionError)>::new(move |error: PositionError| {
            let event = if error.code() == PositionError::PERMISSION_DENIED {
                Event::Permission(PermissionStatus::Denied)
            } else {
                Event::TemporaryFailure
            };
            let _ = sender.send(event);
        });
        // A watch can be cleared on scope cancellation, including a watch used
        // to read just the first position.
        // The web-sys signature changes with its unstable API cfg. Keep
        // catching synchronous failures in both Wasm build profiles.
        let id = Reflect::get(geolocation.as_ref(), &"watchPosition".into())
            .and_then(|method| method.dyn_into::<Function>())
            .and_then(|watch| watch.call3(geolocation.as_ref(), position.as_ref(), error.as_ref(), options.as_ref()))
            .ok()
            .and_then(|value| value.as_f64())
            .ok_or_else(|| ModuleError::Failed("browser could not start Geolocation".into()))? as i32;
        Ok(Self { geolocation, id, _position: position, _error: error, _permission: permission, events })
    }

    async fn next(&mut self) -> Result<Event, ModuleError> {
        self.events.recv().await.ok_or(ModuleError::Cancelled)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.geolocation.clear_watch(self.id);
    }
}

struct PermissionMonitor {
    status: BrowserPermission,
    _changed: Closure<dyn FnMut()>,
}

impl PermissionMonitor {
    fn new(status: BrowserPermission, sender: Sender<Event>) -> Self {
        let current = status.clone();
        let changed = Closure::<dyn FnMut()>::new(move || {
            let _ = sender.send(Event::Permission(permission_status(&current)));
        });
        status.set_onchange(Some(changed.as_ref().unchecked_ref()));
        Self { status, _changed: changed }
    }
}

impl Drop for PermissionMonitor {
    fn drop(&mut self) {
        self.status.set_onchange(None);
    }
}
