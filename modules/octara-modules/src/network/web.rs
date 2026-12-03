use js_sys::Reflect;
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use web_sys::{Event, EventTarget, Navigator, Window};

use crate::network::{Feed, NetworkKind, NetworkStatus};

const CONNECTIVITY_EVENTS: [&str; 2] = ["online", "offline"];

pub(crate) struct Monitor {
    window: Window,
    connection: Option<EventTarget>,
    changed: Closure<dyn FnMut(Event)>,
}

impl Monitor {
    pub(crate) fn start(feed: Feed) -> Option<Self> {
        let window = web_sys::window()?;
        let navigator = window.navigator();
        let connection = property(navigator.as_ref(), "connection").and_then(|value| value.dyn_into::<EventTarget>().ok());
        let source = navigator.clone();
        let details = connection.clone();
        let publish = feed.clone();
        let changed = Closure::new(move |_event: Event| {
            let _ = publish.publish(status(&source, details.as_ref()));
        });
        let monitor = Self { window, connection, changed };
        for event in CONNECTIVITY_EVENTS {
            monitor.window.add_event_listener_with_callback(event, monitor.changed.as_ref().unchecked_ref()).ok()?;
        }
        if let Some(connection) = &monitor.connection {
            let _ = connection.add_event_listener_with_callback("change", monitor.changed.as_ref().unchecked_ref());
        }
        let _ = feed.publish(status(&navigator, monitor.connection.as_ref()));
        Some(monitor)
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        for event in CONNECTIVITY_EVENTS {
            let _ = self.window.remove_event_listener_with_callback(event, self.changed.as_ref().unchecked_ref());
        }
        if let Some(connection) = &self.connection {
            let _ = connection.remove_event_listener_with_callback("change", self.changed.as_ref().unchecked_ref());
        }
    }
}

fn property(object: &JsValue, name: &str) -> Option<JsValue> {
    Reflect::get(object, &JsValue::from_str(name)).ok()
}

fn status(navigator: &Navigator, connection: Option<&EventTarget>) -> NetworkStatus {
    if !navigator.on_line() {
        return NetworkStatus::default();
    }
    let mut state = NetworkStatus { online: true, kind: NetworkKind::Other, expensive: false, constrained: false };
    if let Some(connection) = connection {
        state.kind = match property(connection.as_ref(), "type").and_then(|value| value.as_string()).as_deref() {
            Some("wifi") => NetworkKind::Wifi,
            Some("cellular") => NetworkKind::Cellular,
            Some("ethernet") => NetworkKind::Ethernet,
            _ => NetworkKind::Other,
        };
        state.expensive = state.kind == NetworkKind::Cellular;
        state.constrained = property(connection.as_ref(), "saveData").and_then(|value| value.as_bool()).unwrap_or(false);
    }
    state
}
