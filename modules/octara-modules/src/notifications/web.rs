use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use js_sys::{Array, JSON, Object, Reflect, Uint8Array};
use octara::{Receiver, Sender, TaskCx};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    DomException, Event, MessageEvent, Notification, NotificationOptions, NotificationPermission, PushSubscription,
    PushSubscriptionOptionsInit, ServiceWorkerContainer, ServiceWorkerRegistration, UserActivation, Window,
};

use crate::notifications::timer::{self, DeliveryQueue, Wake};

use super::*;

const TAG_PREFIX: &str = "octara-notification:";
const CLICK_MESSAGE: &str = "octara.notification_tapped";

pub(crate) struct Web {
    window: Window,
    _worker: Option<WorkerListener>,
    push_key: Option<Vec<u8>>,
    commands: Sender<Command>,
    waiting: Arc<Mutex<BTreeSet<CallTicket>>>,
}

enum Command {
    Call { call: Call, ticket: CallTicket, at: Duration },
    Closed { id: String, generation: u64 },
}

impl Web {
    pub(crate) fn install(cx: &mut ModuleInstallCx<'_>, push_key: Option<Vec<u8>>) -> Option<Self> {
        let window = web_sys::window()?;
        let dispatcher = cx.dispatcher();
        let worker = service_workers(&window).and_then(|container| WorkerListener::install(container, dispatcher.clone()).ok());
        let (commands, receiver) = octara::channel();
        let waiting = Arc::new(Mutex::new(BTreeSet::new()));
        let actor = Actor {
            window: window.clone(),
            commands: commands.clone(),
            waiting: waiting.clone(),
            dispatcher,
            pending: DeliveryQueue::default(),
            active: BTreeMap::new(),
            generation: 0,
        };
        cx.build().spawn("octara.notifications.web_delivery", move |task| actor.run(task, receiver));
        Some(Self { window, _worker: worker, push_key, commands, waiting })
    }

    pub(crate) fn call(&mut self, ticket: CallTicket, call: Call, cx: &mut ModuleCallCx<'_>) {
        let current_permission = permission(&self.window);
        match call {
            Call::Permission(PermissionQuery::Request) if current_permission == PermissionStatus::NotDetermined => {
                if activation_missing(&self.window) {
                    let _ = cx.reply::<RequestNotificationPermission>(Err(ModuleError::ActivationRequired));
                    return;
                }
                // Request synchronously while the triggering browser activation
                // is live. The runtime owns the scope-bound completion.
                match Notification::request_permission() {
                    Ok(promise) => {
                        let window = self.window.clone();
                        if let Err(error) = cx.run_async::<RequestNotificationPermission, _>(ticket, |_| async move {
                            JsFuture::from(promise).await.map_err(web_error)?;
                            Ok(permission(&window))
                        }) {
                            let _ = cx.reply::<RequestNotificationPermission>(Err(error));
                        }
                    }
                    Err(error) => {
                        let _ = cx.reply::<RequestNotificationPermission>(Err(web_error(error)));
                    }
                }
            }
            Call::Permission(query) => query.reply(cx, current_permission),
            Call::RemotePush => {
                let window = self.window.clone();
                let key = self.push_key.clone();
                if let Err(error) = cx.run_async::<RegisterRemotePush, _>(ticket, |_| async move { register_push(&window, key).await }) {
                    let _ = cx.reply::<RegisterRemotePush>(Err(error));
                }
            }
            Call::Schedule(_) if current_permission != PermissionStatus::Granted => {
                let error = if current_permission == PermissionStatus::Unavailable {
                    ModuleError::Unavailable
                } else {
                    ModuleError::PermissionDenied
                };
                let _ = cx.reply::<ScheduleNotification>(Err(error));
            }
            call => {
                self.waiting.lock().expect("notification commands").insert(ticket);
                if self.commands.send(Command::Call { call, ticket, at: cx.now() }).is_err() {
                    self.cancel(ticket);
                    let _ = cx.reply_erased(Err(ModuleError::Unavailable));
                }
            }
        }
    }

    pub(crate) fn cancel(&mut self, ticket: CallTicket) {
        self.waiting.lock().expect("notification commands").remove(&ticket);
    }
}

struct Actor {
    window: Window,
    commands: Sender<Command>,
    waiting: Arc<Mutex<BTreeSet<CallTicket>>>,
    dispatcher: ModuleDispatcher,
    pending: DeliveryQueue,
    active: BTreeMap<String, PageNotification>,
    generation: u64,
}

impl Actor {
    async fn run(mut self, task: TaskCx, mut commands: Receiver<Command>) {
        while let Some(wake) = timer::next(&task, &mut commands, self.pending.deadline()).await {
            match wake {
                Wake::Due => {
                    if let Some(notification) = self.pending.pop_due(task.now()) {
                        let _ = self.present(notification).await;
                    }
                }
                Wake::Command(Command::Closed { id, generation }) => {
                    if self.active.get(&id).is_some_and(|notification| notification.generation == generation) {
                        self.active.remove(&id);
                    }
                }
                Wake::Command(Command::Call { call, ticket, at }) => {
                    if self.waiting.lock().expect("notification commands").remove(&ticket) {
                        self.call(call, ticket, at).await;
                    }
                }
            }
        }
    }

    async fn call(&mut self, call: Call, ticket: CallTicket, at: Duration) {
        match call {
            Call::Schedule(notification) => {
                let delay = notification.deliver_after.unwrap_or_default();
                let result = if delay.is_zero() {
                    let id = notification.id.clone();
                    let result = self.present(notification).await;
                    if result.is_ok() {
                        self.pending.cancel(&id);
                    }
                    result
                } else {
                    self.pending.schedule(at.saturating_add(delay), notification);
                    Ok(())
                };
                let _ = self.dispatcher.resolve::<ScheduleNotification>(ticket, result);
            }
            Call::Cancel(id) => {
                self.pending.cancel(&id);
                self.active.remove(&id);
                let result = close_persistent(&self.window, Some(&id)).await;
                let _ = self.dispatcher.resolve::<CancelNotification>(ticket, result);
            }
            Call::CancelAll => {
                self.pending.clear();
                self.active.clear();
                let result = close_persistent(&self.window, None).await;
                let _ = self.dispatcher.resolve::<CancelAllNotifications>(ticket, result);
            }
            Call::Permission(_) | Call::RemotePush => {
                let _ = self.dispatcher.resolve_erased(ticket, Err(ModuleError::Unavailable));
            }
        }
    }

    async fn present(&mut self, notification: LocalNotification) -> Result<(), ModuleError> {
        if permission(&self.window) != PermissionStatus::Granted {
            return Err(ModuleError::PermissionDenied);
        }
        let (click, options) = contents(&notification)?;
        match Notification::new_with_options(&notification.title, &options) {
            Ok(native) => {
                self.generation = self.generation.checked_add(1).expect("notification sequence exhausted");
                let active = PageNotification::new(
                    native,
                    self.window.clone(),
                    self.dispatcher.clone(),
                    self.commands.clone(),
                    click,
                    self.generation,
                );
                self.active.insert(notification.id, active);
                Ok(())
            }
            Err(error) => {
                // Mobile browsers can require a service worker to display a
                // notification even after permission has been granted.
                let Some(worker) = registration(&self.window).await? else { return Err(web_error(error)) };
                let promise = worker.show_notification_with_options(&notification.title, &options).map_err(web_error)?;
                JsFuture::from(promise).await.map_err(web_error)?;
                self.active.remove(&notification.id);
                Ok(())
            }
        }
    }
}

struct PageNotification {
    native: Notification,
    _click: Closure<dyn FnMut(Event)>,
    _close: Closure<dyn FnMut(Event)>,
    generation: u64,
}

impl PageNotification {
    fn new(
        native: Notification,
        window: Window,
        dispatcher: ModuleDispatcher,
        commands: Sender<Command>,
        clicks: ClickData,
        generation: u64,
    ) -> Self {
        let id = clicks.id.clone();
        let click = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            event.prevent_default();
            let _ = window.focus();
            let _ = emit_tap(&dispatcher, clicks.clone().event(None));
        });
        let close = Closure::<dyn FnMut(Event)>::new(move |_| {
            let _ = commands.send(Command::Closed { id: id.clone(), generation });
        });
        native.set_onclick(Some(click.as_ref().unchecked_ref()));
        native.set_onclose(Some(close.as_ref().unchecked_ref()));
        Self { native, _click: click, _close: close, generation }
    }
}

impl Drop for PageNotification {
    fn drop(&mut self) {
        self.native.set_onclick(None);
        self.native.set_onclose(None);
        self.native.close();
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct ClickData {
    id: String,
    data: BTreeMap<String, String>,
}

impl ClickData {
    fn event(self, action_id: Option<String>) -> NotificationTapped {
        NotificationTapped { id: self.id, action_id, data: self.data }
    }
}

#[derive(Deserialize)]
struct ClickMessage {
    #[serde(rename = "type")]
    kind: String,
    notification: String,
    #[serde(default)]
    action: String,
}

struct WorkerListener {
    container: ServiceWorkerContainer,
    message: Closure<dyn FnMut(MessageEvent)>,
}

impl WorkerListener {
    fn install(container: ServiceWorkerContainer, dispatcher: ModuleDispatcher) -> Result<Self, JsValue> {
        let workers = container.clone();
        let message = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
            let Some(controller) = workers.controller() else { return };
            let Some(source) = event.source() else { return };
            if !Object::is(source.as_ref(), controller.as_ref()) {
                return;
            }
            let Some(json) = event.data().as_string() else { return };
            let Ok(message) = serde_json::from_str::<ClickMessage>(&json) else { return };
            if message.kind == CLICK_MESSAGE
                && let Ok(data) = serde_json::from_str::<ClickData>(&message.notification)
                && validate_id(&data.id).is_ok()
            {
                let action = (!message.action.is_empty()).then_some(message.action);
                let _ = emit_tap(&dispatcher, data.event(action));
            }
        });
        container.add_event_listener_with_callback("message", message.as_ref().unchecked_ref())?;
        // With addEventListener, the browser requires an explicit start before
        // it starts dispatching buffered service worker messages to the page.
        if let Ok(start) = Reflect::get(container.as_ref(), &JsValue::from_str("startMessages"))
            && let Ok(start) = start.dyn_into::<js_sys::Function>()
        {
            let _ = start.call0(container.as_ref());
        }
        Ok(Self { container, message })
    }
}

impl Drop for WorkerListener {
    fn drop(&mut self) {
        let _ = self.container.remove_event_listener_with_callback("message", self.message.as_ref().unchecked_ref());
    }
}

fn contents(notification: &LocalNotification) -> Result<(ClickData, NotificationOptions), ModuleError> {
    let click = ClickData { id: notification.id.clone(), data: notification.data.clone() };
    let json = serde_json::to_string(&click).map_err(|_| ModuleError::Failed("could not encode notification data".into()))?;
    let options = NotificationOptions::new();
    let body = [notification.subtitle.as_deref(), notification.body.as_deref()].into_iter().flatten().collect::<Vec<_>>().join("\n");
    options.set_body(&body);
    options.set_data(&JsValue::from_str(&json));
    options.set_tag(&tag(&notification.id));
    if notification.sound == NotificationSound::Silent {
        options.set_silent(Some(true));
    }
    Ok((click, options))
}

fn tag(id: &str) -> String {
    format!("{TAG_PREFIX}{id}")
}

fn permission(window: &Window) -> PermissionStatus {
    if !window.is_secure_context() || !Reflect::has(window.as_ref(), &JsValue::from_str("Notification")).unwrap_or_default() {
        return PermissionStatus::Unavailable;
    }
    match Notification::permission() {
        NotificationPermission::Granted => PermissionStatus::Granted,
        NotificationPermission::Denied => PermissionStatus::Denied,
        NotificationPermission::Default => PermissionStatus::NotDetermined,
        _ => PermissionStatus::Unavailable,
    }
}

fn activation_missing(window: &Window) -> bool {
    Reflect::get(window.navigator().as_ref(), &JsValue::from_str("userActivation"))
        .ok()
        .and_then(|value| value.dyn_into::<UserActivation>().ok())
        .is_some_and(|activation| !activation.is_active())
}

fn service_workers(window: &Window) -> Option<ServiceWorkerContainer> {
    Reflect::get(window.navigator().as_ref(), &JsValue::from_str("serviceWorker")).ok()?.dyn_into().ok()
}

async fn registration(window: &Window) -> Result<Option<ServiceWorkerRegistration>, ModuleError> {
    let Some(container) = service_workers(window) else { return Ok(None) };
    let registration = JsFuture::from(container.get_registration()).await.map_err(web_error)?;
    Ok(registration.dyn_into::<ServiceWorkerRegistration>().ok().filter(|registration| registration.active().is_some()))
}

async fn close_persistent(window: &Window, id: Option<&str>) -> Result<(), ModuleError> {
    let Some(worker) = registration(window).await? else { return Ok(()) };
    let result = JsFuture::from(worker.get_notifications().map_err(web_error)?).await.map_err(web_error)?;
    let tag = id.map(tag);
    for native in Array::from(&result).iter().filter_map(|value| value.dyn_into::<Notification>().ok()) {
        let name = native.tag().unwrap_or_default();
        if name.starts_with(TAG_PREFIX) && tag.as_ref().is_none_or(|tag| tag == &name) {
            native.close();
        }
    }
    Ok(())
}

async fn register_push(window: &Window, key: Option<Vec<u8>>) -> Result<RemotePushToken, ModuleError> {
    let registration = registration(window).await?.ok_or(ModuleError::Unavailable)?;
    let push = registration.push_manager().map_err(web_error)?;
    let subscription = JsFuture::from(push.get_subscription().map_err(web_error)?).await.map_err(web_error)?;
    let subscription = if let Ok(subscription) = subscription.dyn_into::<PushSubscription>() {
        subscription
    } else {
        let key = key.ok_or(ModuleError::Unavailable)?;
        if key.len() != 65 || key[0] != 4 {
            return Err(ModuleError::InvalidArgs("the Web Push key must be an uncompressed P-256 public key".into()));
        }
        if activation_missing(window) {
            return Err(ModuleError::ActivationRequired);
        }
        let options = PushSubscriptionOptionsInit::new();
        options.set_user_visible_only(true);
        options.set_application_server_key_opt_u8_array(Some(&Uint8Array::from(key.as_slice())));
        let promise = push.subscribe_with_options(&options).map_err(web_error)?;
        JsFuture::from(promise).await.map_err(web_error)?.dyn_into().map_err(web_error)?
    };
    let json = JSON::stringify(subscription.to_json().map_err(web_error)?.as_ref()).map_err(web_error)?;
    json.as_string().map(RemotePushToken::WebPush).ok_or_else(|| ModuleError::Failed("could not encode Web Push subscription".into()))
}

fn web_error(error: JsValue) -> ModuleError {
    match error.dyn_into::<DomException>().ok().map(|error| error.name()).as_deref() {
        Some("NotAllowedError" | "SecurityError") => ModuleError::PermissionDenied,
        Some("NotSupportedError") => ModuleError::Unavailable,
        _ => ModuleError::Failed("browser notification operation failed".into()),
    }
}
