mod autostart;
mod shortcuts;
mod tray;

use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

use async_lock::Mutex;
use futures_lite::future::race;
use octara::module::{ModuleDispatcher, RawNativeSurface, WorkerQos};
use octara::{ScopeId, Sender, TaskCx, channel};
use zbus::{Connection, connection::Builder};

use super::*;

pub(super) struct Desktop {
    options: DesktopShellOptions,
    state: Option<Arc<DesktopState>>,
}

struct DesktopState {
    dispatcher: ModuleDispatcher,
    scope: ScopeId,
    trays: Mutex<HashMap<String, tray::Tray>>,
    hotkeys: Mutex<HashMap<String, shortcuts::Hotkey>>,
    login: Arc<Mutex<()>>,
}

impl Desktop {
    pub(super) fn new(options: DesktopShellOptions) -> Self {
        Self { options, state: None }
    }

    pub(super) fn install(&mut self, cx: &mut ModuleInstallCx<'_>) {
        self.state = Some(Arc::new(DesktopState {
            dispatcher: cx.dispatcher(),
            scope: cx.build().scope(),
            trays: Mutex::default(),
            hotkeys: Mutex::default(),
            login: Arc::default(),
        }));
    }

    pub(super) fn call(&self, ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        let Some(state) = self.state.clone() else {
            let _ = cx.reply_erased(Err(ModuleError::Unavailable));
            return;
        };
        macro_rules! handle {
            ($call:ident, $executor:expr) => {
                if request.is::<$call>() {
                    self.run::<$call, _>(ticket, request, cx, $executor);
                    return;
                }
            };
        }
        handle!(UpsertTray, |UpsertTray(config), task| state.upsert_tray(config, task));
        handle!(RemoveTray, |RemoveTray { id }, _| state.remove_tray(id));
        if request.is::<RegisterGlobalHotkey>() {
            let parent = match cx.surface().and_then(|surface| surface.raw_native()) {
                Some(RawNativeSurface::Xlib { window, .. }) => format!("x11:{window:x}"),
                // Empty is the portal convention for requests without an exported parent.
                _ => String::new(),
            };
            self.run::<RegisterGlobalHotkey, _>(ticket, request, cx, move |request, task| state.register_hotkey(request, parent, task));
            return;
        }
        handle!(UnregisterGlobalHotkey, |UnregisterGlobalHotkey { id }, _| state.unregister_hotkey(id));
        let options = self.options.clone();
        handle!(SetLaunchAtLogin, |SetLaunchAtLogin { enabled }, task: TaskCx| async move {
            let order = state.login.lock_arc().await;
            task.work(WorkerQos::Utility, move || {
                let _order = order;
                autostart::set_enabled(&options, enabled)
            })
            .await
        });
        handle!(GetLaunchAtLogin, |_, task: TaskCx| async move {
            let order = state.login.lock_arc().await;
            task.work(WorkerQos::Utility, move || {
                let _order = order;
                autostart::is_enabled(&options)
            })
            .await
        });
        let _ = cx.reply_erased(Err(ModuleError::Unavailable));
    }

    fn run<C: ModuleCall, F: Future<Output = Result<C::Output, ModuleError>> + 'static>(
        &self,
        ticket: CallTicket,
        request: Box<dyn Any>,
        cx: &mut ModuleCallCx<'_>,
        execute: impl FnOnce(C, TaskCx) -> F + 'static,
    ) where
        C::Output: Send,
    {
        let result = cx.downcast::<C>(request).and_then(|request| cx.run_async::<C, _>(ticket, move |task| execute(request, task)));
        if let Err(error) = result {
            let _ = cx.reply::<C>(Err(error));
        }
    }

    pub(super) fn shutdown(&mut self) {
        self.state.take();
    }
}

impl DesktopState {
    async fn upsert_tray(self: Arc<Self>, config: TrayConfig, task: TaskCx) -> Result<(), ModuleError> {
        valid_id(&config.id)?;
        let mut trays = self.trays.lock().await;
        let icon = if let Some(icon) = config.icon.clone() {
            Some(task.work(WorkerQos::Utility, move || tray::decode_icon(&icon)).await?)
        } else {
            None
        };
        let id = config.id.clone();
        if let Some(tray) = trays.get_mut(&id)
            && !tray.is_closed()
        {
            return tray.update(config, icon).await;
        }
        let tray = tray::Tray::create(config, icon, self.dispatcher.clone(), self.scope, &task).await?;
        trays.insert(id, tray);
        Ok(())
    }

    async fn remove_tray(self: Arc<Self>, id: String) -> Result<(), ModuleError> {
        valid_id(&id)?;
        let mut trays = self.trays.lock().await;
        if let Some(tray) = trays.remove(&id) {
            tray.close().await;
        }
        Ok(())
    }

    async fn register_hotkey(self: Arc<Self>, request: RegisterGlobalHotkey, parent: String, task: TaskCx) -> Result<(), ModuleError> {
        let RegisterGlobalHotkey { id, chord } = request;
        valid_id(&id)?;
        let mut hotkeys = self.hotkeys.lock().await;
        hotkeys.retain(|_, hotkey| !hotkey.is_closed());
        if hotkeys.contains_key(&id) {
            return Err(ModuleError::Busy);
        }
        let trigger = shortcuts::trigger(chord).ok_or_else(|| ModuleError::InvalidArgs("unsupported Linux global shortcut key".into()))?;
        if hotkeys.values().any(|hotkey| hotkey.trigger() == trigger) {
            return Err(ModuleError::Busy);
        }
        let hotkey = shortcuts::Hotkey::register(id.clone(), trigger, &parent, self.dispatcher.clone(), self.scope, &task).await?;
        hotkeys.insert(id, hotkey);
        Ok(())
    }

    async fn unregister_hotkey(self: Arc<Self>, id: String) -> Result<(), ModuleError> {
        valid_id(&id)?;
        let mut hotkeys = self.hotkeys.lock().await;
        if let Some(hotkey) = hotkeys.remove(&id) {
            hotkey.close().await;
        }
        Ok(())
    }
}

/// Retains a D-Bus signal subscription in the app's root scope while the
/// platform resource that owns it is live.
fn subscribe(
    scope: ScopeId,
    task: &TaskCx,
    label: &'static str,
    monitor: impl Future<Output = ()> + 'static,
) -> Result<Sender<()>, ModuleError> {
    let (keep_open, mut closed) = channel();
    task.write(move |write| {
        write.spawn_in(scope, label, move |_| async move {
            race(monitor, async {
                let _ = closed.recv().await;
            })
            .await;
        })
    })
    .ok_or(ModuleError::Cancelled)?;
    Ok(keep_open)
}

/// A platform connection whose native I/O runs on an app-owned task. Dropping
/// the owner closes the connection and releases its tray or portal session.
struct Bus {
    connection: Connection,
    _keep_open: Sender<()>,
}

impl Bus {
    async fn connect(builder: Builder<'_>, scope: ScopeId, task: &TaskCx) -> Result<Self, ModuleError> {
        let connection =
            builder.internal_executor(false).method_timeout(Duration::from_secs(5)).build().await.map_err(|_| ModuleError::Unavailable)?;
        let driver = connection.clone();
        let (keep_open, mut closed) = channel::<()>();
        task.write(move |write| {
            write.spawn_in(scope, "desktop-shell D-Bus", move |_| async move {
                race(
                    async {
                        while !driver.is_closed() {
                            driver.executor().tick().await;
                        }
                    },
                    async {
                        let _ = closed.recv().await;
                        let _ = driver.clone().close().await;
                    },
                )
                .await;
            })
        })
        .ok_or(ModuleError::Cancelled)?;
        Ok(Self { connection, _keep_open: keep_open })
    }

    async fn close(self) {
        let _ = self.connection.close().await;
    }
}

fn bus_error(error: zbus::Error) -> ModuleError {
    match error {
        zbus::Error::MethodError(name, _, _) => match name.as_str() {
            "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.NameHasNoOwner"
            | "org.freedesktop.DBus.Error.UnknownMethod"
            | "org.freedesktop.DBus.Error.UnknownObject"
            | "org.freedesktop.DBus.Error.UnknownInterface" => ModuleError::Unavailable,
            "org.freedesktop.DBus.Error.AccessDenied" | "org.freedesktop.portal.Error.NotAllowed" => ModuleError::PermissionDenied,
            "org.freedesktop.portal.Error.Cancelled" => ModuleError::Cancelled,
            _ => ModuleError::Failed(format!("desktop D-Bus operation returned {name}")),
        },
        _ => ModuleError::Failed(format!("desktop D-Bus operation failed: {error}")),
    }
}
