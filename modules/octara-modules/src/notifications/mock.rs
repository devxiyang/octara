use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use octara::Sender;

use super::*;
use crate::notifications::timer::{self, DeliveryQueue};

/// A deterministic notification backend and its test control handle.
///
/// Clone it before installing it into an app so the test can change permission
/// outcomes, inspect delivery, and simulate taps.
#[derive(Default)]
pub struct MockNotifications {
    state: Arc<Mutex<State>>,
    installed: bool,
}

impl Clone for MockNotifications {
    fn clone(&self) -> Self {
        Self { state: self.state.clone(), installed: false }
    }
}

pub fn mock() -> MockNotifications {
    MockNotifications::default()
}

struct State {
    permission: PermissionStatus,
    request_outcome: PermissionStatus,
    push_token: Option<RemotePushToken>,
    pending: DeliveryQueue,
    delivered: BTreeMap<String, LocalNotification>,
    binding: Option<(ModuleDispatcher, Sender<()>)>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            permission: PermissionStatus::NotDetermined,
            request_outcome: PermissionStatus::Granted,
            push_token: Some(RemotePushToken::Mock(b"octara-mock-push-token".to_vec())),
            pending: DeliveryQueue::default(),
            delivered: BTreeMap::new(),
            binding: None,
        }
    }
}

impl MockNotifications {
    pub fn set_permission(&self, status: PermissionStatus) {
        self.state.lock().expect("mock notifications").permission = status;
    }

    /// The transition made by the next permission request from NotDetermined.
    pub fn set_request_outcome(&self, status: PermissionStatus) {
        self.state.lock().expect("mock notifications").request_outcome = status;
    }

    pub fn set_push_token(&self, token: Option<RemotePushToken>) {
        self.state.lock().expect("mock notifications").push_token = token;
    }

    pub fn delivered(&self, id: &str) -> bool {
        self.state.lock().expect("mock notifications").delivered.contains_key(id)
    }

    pub fn tap(&self, id: &str) -> Result<bool, ModuleError> {
        self.tap_action(id, None)
    }

    /// Queue a tap for the next application cycle. A pending, cancelled, or
    /// unknown notification returns `Ok(false)`.
    pub fn tap_action(&self, id: &str, action_id: Option<String>) -> Result<bool, ModuleError> {
        let state = self.state.lock().expect("mock notifications");
        let Some(notification) = state.delivered.get(id) else { return Ok(false) };
        let (dispatcher, _) = state.binding.as_ref().ok_or(ModuleError::Unavailable)?;
        let dispatcher = dispatcher.clone();
        let event = NotificationTapped { id: id.to_owned(), action_id, data: notification.data.clone() };
        drop(state);
        emit_tap(&dispatcher, event)?;
        Ok(true)
    }
}

impl OctaraModule for MockNotifications {
    fn id(&self) -> ModuleId {
        ID
    }

    fn install(&mut self, cx: &mut ModuleInstallCx<'_>) -> Result<(), ModuleError> {
        let mut state = self.state.lock().expect("mock notifications");
        if state.binding.is_some() {
            return Err(ModuleError::Busy);
        }
        let (changed, mut commands) = octara::channel();
        state.binding = Some((cx.dispatcher(), changed));
        self.installed = true;
        drop(state);

        let state = self.state.clone();
        cx.build().spawn("octara.notifications.mock_delivery", move |task| async move {
            loop {
                let deadline = {
                    let mut state = state.lock().expect("mock notifications");
                    if state.binding.is_none() {
                        break;
                    }
                    while let Some(notification) = state.pending.pop_due(task.now()) {
                        state.delivered.insert(notification.id.clone(), notification);
                    }
                    state.pending.deadline()
                };
                if timer::next(&task, &mut commands, deadline).await.is_none() {
                    break;
                }
            }
        });
        Ok(())
    }

    fn call(&mut self, _: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        let Some(call) = Call::decode(request, cx) else { return };
        let mut state = self.state.lock().expect("mock notifications");
        match call {
            Call::Permission(query) => {
                if matches!(query, PermissionQuery::Request) && state.permission == PermissionStatus::NotDetermined {
                    state.permission = state.request_outcome;
                }
                query.reply(cx, state.permission);
            }
            Call::Schedule(notification) => {
                let result = if state.permission == PermissionStatus::Granted {
                    let delay = notification.deliver_after.unwrap_or_default();
                    if delay.is_zero() {
                        state.pending.cancel(&notification.id);
                        state.delivered.insert(notification.id.clone(), notification);
                    } else {
                        state.pending.schedule(cx.now().saturating_add(delay), notification);
                    }
                    wake_delivery(&state);
                    Ok(())
                } else if state.permission == PermissionStatus::Unavailable {
                    Err(ModuleError::Unavailable)
                } else {
                    Err(ModuleError::PermissionDenied)
                };
                let _ = cx.reply::<ScheduleNotification>(result);
            }
            Call::Cancel(id) => {
                state.pending.cancel(&id);
                state.delivered.remove(&id);
                wake_delivery(&state);
                let _ = cx.reply::<CancelNotification>(Ok(()));
            }
            Call::CancelAll => {
                state.pending.clear();
                state.delivered.clear();
                wake_delivery(&state);
                let _ = cx.reply::<CancelAllNotifications>(Ok(()));
            }
            Call::RemotePush => {
                let result = state.push_token.clone().ok_or(ModuleError::Unavailable);
                let _ = cx.reply::<RegisterRemotePush>(result);
            }
        }
    }

    fn shutdown(&mut self) {
        if std::mem::take(&mut self.installed) {
            let mut state = self.state.lock().expect("mock notifications");
            state.binding = None;
            state.pending.clear();
            state.delivered.clear();
        }
    }
}

impl Drop for MockNotifications {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn wake_delivery(state: &State) {
    if let Some((_, wake)) = &state.binding {
        let _ = wake.send(());
    }
}
