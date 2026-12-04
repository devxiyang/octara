use std::sync::{Arc, Mutex};

use octara::module::{CallTicket, ModuleDispatcher, ModuleError, ModuleInstallCx};
use octara::{Receiver, Sender, channel};

use crate::location::{LocationChanged, LocationHandle, LocationState, PermissionStatus, Position};

#[derive(Clone)]
pub(crate) struct Feed(Arc<Mutex<State>>);

struct State {
    current: LocationState,
    dispatcher: Option<ModuleDispatcher>,
    published: Option<LocationState>,
    resync: Option<Sender<()>>,
    resync_pending: bool,
    active: Option<ActiveWatch>,
    mock_position: Option<Position>,
    checking_permission: bool,
    permission_revision: u64,
    closed: bool,
}

struct ActiveWatch {
    ticket: CallTicket,
    stop: Sender<Result<(), ModuleError>>,
}

impl Feed {
    pub(crate) fn new(permission: PermissionStatus) -> Self {
        Self(Arc::new(Mutex::new(State {
            current: LocationState { permission, position: None },
            dispatcher: None,
            published: Some(LocationState { permission, position: None }),
            resync: None,
            resync_pending: false,
            active: None,
            mock_position: None,
            checking_permission: false,
            permission_revision: 0,
            closed: false,
        })))
    }

    pub(crate) fn install(&self, cx: &mut ModuleInstallCx<'_>) {
        let (resync, mut wake) = channel();
        let initial = {
            let mut state = self.0.lock().unwrap();
            state.dispatcher = Some(cx.dispatcher());
            state.resync = Some(resync);
            state.current
        };
        let build = cx.build();
        let signal = build.signal(initial);
        build.provide_env::<LocationHandleKey>(LocationHandle(signal.read_only()));
        let feed = self.clone();
        build.on_module_event::<LocationChanged>(move |write, _| {
            // Read the latest state even if several updates or a stop were queued together.
            write.set(signal, feed.0.lock().unwrap().current);
        });
        let feed = self.clone();
        build.spawn("location signal resync", move |task| async move {
            while wake.recv().await.is_some() {
                let mut state = feed.0.lock().unwrap();
                state.resync_pending = false;
                task.write(|write| write.set(signal, state.current));
            }
        });
    }

    pub(crate) fn permission(&self) -> PermissionStatus {
        self.0.lock().unwrap().current.permission
    }

    pub(crate) fn set_permission(&self, permission: PermissionStatus) -> Result<(), ModuleError> {
        self.0.lock().unwrap().set_permission(permission)
    }

    pub(crate) fn permission_operation(&self) -> Result<PermissionOperation, ModuleError> {
        let mut state = self.0.lock().unwrap();
        state.ensure_open()?;
        if state.checking_permission {
            return Err(ModuleError::Busy);
        }
        state.checking_permission = true;
        Ok(PermissionOperation { feed: self.clone(), revision: state.permission_revision })
    }

    pub(crate) fn authorized_revision(&self) -> Result<u64, ModuleError> {
        let state = self.0.lock().unwrap();
        state.require_permission()?;
        Ok(state.permission_revision)
    }

    pub(crate) fn complete_position(&self, revision: u64, result: Result<Position, ModuleError>) -> Result<Position, ModuleError> {
        let mut state = self.0.lock().unwrap();
        state.require_permission()?;
        if revision != state.permission_revision {
            return Err(ModuleError::Cancelled);
        }
        if matches!(result, Err(ModuleError::PermissionDenied)) {
            let _ = state.set_permission(PermissionStatus::Denied);
        }
        result
    }

    pub(crate) fn mock_position(&self) -> Result<Position, ModuleError> {
        self.0.lock().unwrap().mock_position.ok_or_else(|| ModuleError::Failed("mock location has no fix".into()))
    }

    pub(crate) fn set_mock_position(&self, position: Position) -> Result<(), ModuleError> {
        if !position.is_valid() {
            return Err(ModuleError::InvalidArgs("mock location requires a valid fix".into()));
        }
        let mut state = self.0.lock().unwrap();
        state.ensure_open()?;
        state.mock_position = Some(position);
        if state.active.is_some() {
            let updated = LocationState { position: Some(position), ..state.current };
            state.publish(updated)?;
        }
        Ok(())
    }

    pub(crate) fn start_watch(&self, ticket: CallTicket, mock: bool) -> Result<(Watch, Receiver<Result<(), ModuleError>>), ModuleError> {
        let mut state = self.0.lock().unwrap();
        state.require_permission()?;
        if state.active.is_some() {
            return Err(ModuleError::Busy);
        }
        if mock {
            let updated = LocationState { position: state.mock_position, ..state.current };
            state.publish(updated)?;
        }
        let (stop, receiver) = channel();
        state.active = Some(ActiveWatch { ticket, stop });
        Ok((Watch { feed: self.clone(), ticket }, receiver))
    }

    pub(crate) fn stop_watch(&self) -> Result<(), ModuleError> {
        let mut state = self.0.lock().unwrap();
        let result = state.clear_position();
        if let Some(active) = state.active.take() {
            let _ = active.stop.send(Ok(()));
        }
        result
    }

    pub(crate) fn close(&self) {
        let mut state = self.0.lock().unwrap();
        state.closed = true;
        state.active = None;
        state.dispatcher = None;
        state.resync = None;
        state.current.position = None;
        state.mock_position = None;
    }
}

impl State {
    fn ensure_open(&self) -> Result<(), ModuleError> {
        if self.closed { Err(ModuleError::Cancelled) } else { Ok(()) }
    }

    fn require_permission(&self) -> Result<(), ModuleError> {
        self.ensure_open()?;
        match self.current.permission {
            PermissionStatus::Granted => Ok(()),
            PermissionStatus::Unavailable => Err(ModuleError::Unavailable),
            _ => Err(ModuleError::PermissionDenied),
        }
    }

    fn set_permission(&mut self, permission: PermissionStatus) -> Result<(), ModuleError> {
        self.ensure_open()?;
        if self.current.permission == permission {
            return self.publish(self.current);
        }
        self.permission_revision += 1;
        let mut updated = self.current;
        updated.permission = permission;
        if permission != PermissionStatus::Granted {
            updated.position = None;
            if let Some(active) = self.active.take() {
                let reason =
                    if permission == PermissionStatus::Unavailable { ModuleError::Unavailable } else { ModuleError::PermissionDenied };
                let _ = active.stop.send(Err(reason));
            }
        }
        self.publish(updated)
    }

    fn clear_position(&mut self) -> Result<(), ModuleError> {
        self.publish(LocationState { position: None, ..self.current })
    }

    fn publish(&mut self, updated: LocationState) -> Result<(), ModuleError> {
        self.current = updated;
        if self.published != Some(updated) {
            if let Some(dispatcher) = &self.dispatcher {
                match dispatcher.emit(LocationChanged(updated)) {
                    Ok(()) => {}
                    Err(ModuleError::Busy) => {
                        self.published = None;
                        // A full module inbox must still clear a revoked fix.
                        if !self.resync_pending {
                            self.resync_pending = self.resync.as_ref().is_some_and(|wake| wake.send(()).is_ok());
                        }
                        return Ok(());
                    }
                    Err(error) => return Err(error),
                }
            }
            self.published = Some(updated);
        }
        Ok(())
    }
}

pub(crate) struct PermissionOperation {
    feed: Feed,
    revision: u64,
}

impl PermissionOperation {
    pub(crate) fn complete(self, permission: PermissionStatus) -> Result<PermissionStatus, ModuleError> {
        let mut state = self.feed.0.lock().unwrap();
        if state.permission_revision == self.revision {
            state.set_permission(permission)?;
        }
        Ok(state.current.permission)
    }
}

impl Drop for PermissionOperation {
    fn drop(&mut self) {
        self.feed.0.lock().unwrap().checking_permission = false;
    }
}

pub(crate) struct Watch {
    feed: Feed,
    ticket: CallTicket,
}

impl Watch {
    #[cfg(all(feature = "platform", any(target_os = "ios", target_os = "macos", all(target_arch = "wasm32", target_os = "unknown"))))]
    pub(crate) fn observe_permission(&self, permission: PermissionStatus) -> Result<(), ModuleError> {
        let mut state = self.feed.0.lock().unwrap();
        if state.active.as_ref().is_none_or(|watch| watch.ticket != self.ticket) {
            return Err(ModuleError::Cancelled);
        }
        state.set_permission(permission)?;
        state.require_permission()
    }

    pub(crate) fn record_result(&self, result: &Result<(), ModuleError>) {
        if matches!(result, Err(ModuleError::PermissionDenied)) {
            let mut state = self.feed.0.lock().unwrap();
            if state.active.as_ref().is_some_and(|watch| watch.ticket == self.ticket) {
                let _ = state.set_permission(PermissionStatus::Denied);
            }
        }
    }

    #[cfg(all(
        feature = "platform",
        any(target_os = "ios", target_os = "macos", target_os = "linux", all(target_arch = "wasm32", target_os = "unknown"))
    ))]
    pub(crate) fn publish(&self, position: Position) -> Result<(), ModuleError> {
        if !position.is_valid() {
            return Ok(());
        }
        let mut state = self.feed.0.lock().unwrap();
        state.require_permission()?;
        if state.active.as_ref().is_none_or(|watch| watch.ticket != self.ticket) {
            return Err(ModuleError::Cancelled);
        }
        let updated = LocationState { position: Some(position), ..state.current };
        state.publish(updated)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let mut state = self.feed.0.lock().unwrap();
        if state.active.as_ref().is_some_and(|watch| watch.ticket == self.ticket) {
            state.active = None;
            let _ = state.clear_position();
        }
    }
}

pub struct LocationHandleKey;
impl octara::EnvKey for LocationHandleKey {
    type Value = LocationHandle;
}
