use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use futures_lite::{StreamExt, future};
use octara::{Receiver, Sender, TaskCx};
use zbus::connection::Builder;
use zbus::proxy::{Builder as ProxyBuilder, CacheProperties};
use zbus::zvariant::Value;
use zbus::{Connection, Message, Proxy};

use crate::notifications::timer::{self, DeliveryQueue, Wake};

use super::*;

const SERVICE: &str = "org.freedesktop.Notifications";
const OBJECT: &str = "/org/freedesktop/Notifications";
const METHOD_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct Linux {
    commands: Sender<Command>,
    waiting: Arc<Mutex<BTreeSet<CallTicket>>>,
}

struct Command {
    call: Call,
    ticket: CallTicket,
    at: Duration,
}

impl Linux {
    pub(crate) fn install(cx: &mut ModuleInstallCx<'_>) -> Self {
        let (commands, receiver) = octara::channel();
        let waiting = Arc::new(Mutex::new(BTreeSet::new()));
        let pending = waiting.clone();
        let dispatcher = cx.dispatcher();
        cx.build().spawn("octara.notifications.freedesktop", move |task| async move {
            run(task, receiver, dispatcher, pending).await;
        });
        Self { commands, waiting }
    }

    pub(crate) fn call(&mut self, ticket: CallTicket, call: Call, cx: &mut ModuleCallCx<'_>) {
        if matches!(call, Call::RemotePush) {
            let _ = cx.reply::<RegisterRemotePush>(Err(ModuleError::Unavailable));
            return;
        }
        self.waiting.lock().expect("notification commands").insert(ticket);
        if let Err(Command { call, .. }) = self.commands.send(Command { call, ticket, at: cx.now() }) {
            self.cancel(ticket);
            reply_unavailable(call, cx);
        }
    }

    pub(crate) fn cancel(&mut self, ticket: CallTicket) {
        self.waiting.lock().expect("notification commands").remove(&ticket);
    }
}

fn reply_unavailable(call: Call, cx: &mut ModuleCallCx<'_>) {
    match call {
        Call::Permission(query) => query.reply(cx, PermissionStatus::Unavailable),
        _ => {
            let _ = cx.reply_erased(Err(ModuleError::Unavailable));
        }
    }
}

async fn run(task: TaskCx, mut commands: Receiver<Command>, dispatcher: ModuleDispatcher, waiting: Arc<Mutex<BTreeSet<CallTicket>>>) {
    let connection = connect().await;
    if let Ok(connection) = connection {
        let drive_socket = async {
            loop {
                connection.executor().tick().await;
            }
        };
        future::or(listen(&task, &connection, &mut commands, &dispatcher, &waiting), drive_socket).await.ok();
    }
    // Finish commands already queued if the session bus could not be opened
    // or disconnected later.
    while let Some(command) = commands.recv().await {
        if waiting.lock().expect("notification commands").remove(&command.ticket) {
            if let Call::Permission(query) = command.call {
                query.resolve(&dispatcher, command.ticket, Ok(PermissionStatus::Unavailable));
            } else {
                let _ = dispatcher.resolve_erased(command.ticket, Err(ModuleError::Unavailable));
            }
        }
    }
}

async fn connect() -> zbus::Result<Connection> {
    // The app's scope task drives zbus I/O. It owns no pool or waiting thread.
    Builder::session()?.internal_executor(false).method_timeout(METHOD_TIMEOUT).build().await
}

async fn listen(
    task: &TaskCx,
    connection: &Connection,
    commands: &mut Receiver<Command>,
    dispatcher: &ModuleDispatcher,
    waiting: &Mutex<BTreeSet<CallTicket>>,
) -> zbus::Result<()> {
    let proxy = ProxyBuilder::<Proxy<'_>>::new(connection)
        .destination(SERVICE)?
        .path(OBJECT)?
        .interface(SERVICE)?
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let mut signals = proxy.receive_all_signals().await?;
    let mut pending = DeliveryQueue::default();
    let mut delivered = BTreeMap::new();
    loop {
        let from_bus = async { Input::Signal(signals.next().await) };
        let from_app = async { Input::App(timer::next(task, commands, pending.deadline()).await) };
        match future::or(from_bus, from_app).await {
            Input::Signal(Some(message)) => receive(&message, &mut delivered, dispatcher),
            Input::Signal(None) | Input::App(None) => return Ok(()),
            Input::App(Some(Wake::Due)) => {
                if let Some(notification) = pending.pop_due(task.now()) {
                    let _ = present(&proxy, &mut delivered, notification).await;
                }
            }
            Input::App(Some(Wake::Command(Command { call, ticket, at }))) => {
                if !waiting.lock().expect("notification commands").remove(&ticket) {
                    continue;
                }
                match call {
                    Call::Permission(query) => {
                        let status =
                            service(&proxy, &mut delivered).await.map_or(PermissionStatus::Unavailable, |_| PermissionStatus::Granted);
                        query.resolve(dispatcher, ticket, Ok(status));
                    }
                    Call::Schedule(notification) => {
                        let delay = notification.deliver_after.unwrap_or_default();
                        let result = if delay.is_zero() {
                            let id = notification.id.clone();
                            let result = present(&proxy, &mut delivered, notification).await;
                            if result.is_ok() {
                                pending.cancel(&id);
                            }
                            result
                        } else {
                            service(&proxy, &mut delivered).await.map(|_| pending.schedule(at.saturating_add(delay), notification))
                        };
                        let _ = dispatcher.resolve::<ScheduleNotification>(ticket, result);
                    }
                    Call::Cancel(id) => {
                        pending.cancel(&id);
                        let result = close(&proxy, &mut delivered, &id).await;
                        let _ = dispatcher.resolve::<CancelNotification>(ticket, result);
                    }
                    Call::CancelAll => {
                        pending.clear();
                        let result = close_all(&proxy, &mut delivered).await;
                        let _ = dispatcher.resolve::<CancelAllNotifications>(ticket, result);
                    }
                    Call::RemotePush => {
                        let _ = dispatcher.resolve::<RegisterRemotePush>(ticket, Err(ModuleError::Unavailable));
                    }
                }
            }
        }
    }
}

enum Input {
    Signal(Option<Message>),
    App(Option<Wake<Command>>),
}

struct Active {
    daemon: String,
    system_id: u32,
    data: BTreeMap<String, String>,
}

type Delivered = BTreeMap<String, Active>;

async fn service<'a>(proxy: &Proxy<'a>, delivered: &mut Delivered) -> Result<(Proxy<'a>, Vec<String>), ModuleError> {
    let capabilities = proxy.call_method("GetCapabilities", &()).await.map_err(module_error)?;
    let daemon = capabilities.header().sender().ok_or(ModuleError::Unavailable)?.to_string();
    // IDs belong to one daemon instance. A restarted daemon can reuse an ID
    // for another notification, so close and replace only on the same peer.
    delivered.retain(|_, active| active.daemon == daemon);
    let capable = capabilities.body().deserialize().map_err(module_error)?;
    let owner = ProxyBuilder::<Proxy<'_>>::new(proxy.connection())
        .destination(daemon)
        .map_err(module_error)?
        .path(OBJECT)
        .map_err(module_error)?
        .interface(SERVICE)
        .map_err(module_error)?
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(module_error)?;
    Ok((owner, capable))
}

async fn present(proxy: &Proxy<'_>, delivered: &mut Delivered, notification: LocalNotification) -> Result<(), ModuleError> {
    let (owner, capable) = service(proxy, delivered).await?;
    let replace = delivered.get(&notification.id).map_or(0, |active| active.system_id);
    let app_name = std::env::current_exe().ok().and_then(|path| path.file_stem()?.to_str().map(str::to_owned));
    let summary = notification.title;
    let body = [notification.subtitle, notification.body].into_iter().flatten().collect::<Vec<_>>().join("\n");
    let body = if capable.iter().any(|capability| capability == "body-markup") {
        body.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
    } else {
        body
    };
    let actions = if capable.iter().any(|capability| capability == "actions") { &["default", "Open"][..] } else { &[] };
    let mut hints = HashMap::new();
    if notification.sound == NotificationSound::Silent {
        hints.insert("suppress-sound", Value::from(true));
    }
    let arguments = (app_name.as_deref().unwrap_or("Octara"), replace, "", summary, body, actions, hints, -1_i32);
    let system_id = owner.call("Notify", &arguments).await.map_err(module_error)?;
    delivered.insert(notification.id, Active { daemon: owner.destination().to_string(), system_id, data: notification.data });
    Ok(())
}

async fn close(proxy: &Proxy<'_>, delivered: &mut Delivered, id: &str) -> Result<(), ModuleError> {
    if !delivered.contains_key(id) {
        return Ok(());
    }
    let (owner, _) = service(proxy, delivered).await?;
    if let Some(active) = delivered.get(id) {
        owner.call::<_, _, ()>("CloseNotification", &(active.system_id,)).await.map_err(module_error)?;
        delivered.remove(id);
    }
    Ok(())
}

async fn close_all(proxy: &Proxy<'_>, delivered: &mut Delivered) -> Result<(), ModuleError> {
    if delivered.is_empty() {
        return Ok(());
    }
    let (owner, _) = service(proxy, delivered).await?;
    let mut first_error = None;
    for id in delivered.keys().cloned().collect::<Vec<_>>() {
        let system_id = delivered[&id].system_id;
        match owner.call::<_, _, ()>("CloseNotification", &(system_id,)).await {
            Ok(()) => {
                delivered.remove(&id);
            }
            Err(error) => {
                first_error.get_or_insert_with(|| module_error(error));
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

fn receive(message: &Message, delivered: &mut Delivered, dispatcher: &ModuleDispatcher) {
    let header = message.header();
    let (Some(sender), Some(member)) = (header.sender(), header.member()) else { return };
    let message_body = message.body();
    let (system_id, action) = match member.as_str() {
        "ActionInvoked" => match message_body.deserialize::<(u32, &str)>() {
            Ok((id, action)) => (id, Some(action)),
            Err(_) => return,
        },
        "NotificationClosed" => match message_body.deserialize::<(u32, u32)>() {
            Ok((id, _)) => (id, None),
            Err(_) => return,
        },
        _ => return,
    };
    let Some((id, active)) = delivered.iter().find(|(_, active)| active.system_id == system_id && active.daemon == sender.as_str()) else {
        return;
    };
    if let Some(action) = action {
        let event =
            NotificationTapped { id: id.clone(), action_id: (action != "default").then(|| action.to_owned()), data: active.data.clone() };
        let _ = emit_tap(dispatcher, event);
    } else {
        let id = id.clone();
        delivered.remove(&id);
    }
}

fn module_error(error: zbus::Error) -> ModuleError {
    match error {
        zbus::Error::MethodError(name, _, _) => match name.as_str() {
            "org.freedesktop.DBus.Error.ServiceUnknown" | "org.freedesktop.DBus.Error.NameHasNoOwner" => ModuleError::Unavailable,
            "org.freedesktop.DBus.Error.AccessDenied" => ModuleError::PermissionDenied,
            _ => ModuleError::Failed("the notification daemon rejected the request".into()),
        },
        zbus::Error::InputOutput(_) | zbus::Error::Address(_) => ModuleError::Unavailable,
        _ => ModuleError::Failed("could not communicate with the notification daemon".into()),
    }
}
