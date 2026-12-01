use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use octara::module::{ModuleDispatcher, ModuleEvent};
use octara::{Answer, Ask, Point};

use super::*;

#[derive(Default)]
struct State {
    dispatcher: Option<ModuleDispatcher>,
    trays: HashMap<String, TrayConfig>,
    hotkeys: HashMap<String, Chord>,
    launch_at_login: bool,
}

#[derive(Default)]
pub struct MockDesktopShell {
    state: Arc<Mutex<State>>,
}

/// A handle for driving desktop interactions through the same ingress as native callbacks.
#[derive(Clone)]
pub struct MockDesktopShellHandle {
    state: Arc<Mutex<State>>,
}

impl MockDesktopShell {
    pub fn handle(&self) -> MockDesktopShellHandle {
        MockDesktopShellHandle { state: self.state.clone() }
    }
}

impl MockDesktopShellHandle {
    pub fn trigger_tray_click(&self, id: &str) -> Result<(), ModuleError> {
        self.emit(|state| state.trays.contains_key(id).then(|| TrayClicked { id: id.into() }))
    }

    pub fn trigger_tray_menu(&self, tray_id: &str, item_id: &str) -> Result<(), ModuleError> {
        self.emit(|state| {
            let menu = state.trays.get(tray_id)?.menu.as_ref()?;
            // Reuse the core menu's rules for disabled actions and submenus.
            let selection = Answer::Menu(Some(item_id.into()));
            let offered = Ask::Menu { menu: menu.clone(), at: Point::default() };
            selection.fits(&offered).then(|| TrayMenuSelected { tray_id: tray_id.into(), item_id: item_id.into() })
        })
    }

    pub fn trigger_hotkey(&self, id: &str) -> Result<(), ModuleError> {
        self.emit(|state| state.hotkeys.contains_key(id).then(|| GlobalHotkeyPressed { id: id.into() }))
    }

    fn emit<E: ModuleEvent + Send>(&self, event: impl FnOnce(&State) -> Option<E>) -> Result<(), ModuleError> {
        let (dispatcher, event) = {
            let state = self.state.lock().expect("mock desktop shell state");
            let dispatcher = state.dispatcher.clone().ok_or(ModuleError::Unavailable)?;
            let event = event(&state).ok_or(ModuleError::InvalidArgs("desktop shell target is inactive".into()))?;
            (dispatcher, event)
        };
        dispatcher.emit(event)
    }
}

impl OctaraModule for MockDesktopShell {
    fn id(&self) -> ModuleId {
        ID
    }

    fn install(&mut self, cx: &mut ModuleInstallCx<'_>) -> Result<(), ModuleError> {
        self.state.lock().expect("mock desktop shell state").dispatcher = Some(cx.dispatcher());
        Ok(())
    }

    fn call(&mut self, _ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        let mut state = self.state.lock().expect("mock desktop shell state");
        macro_rules! handle {
            ($call:ident, $apply:expr) => {
                if request.is::<$call>() {
                    let result = cx.downcast::<$call>(request).and_then($apply);
                    drop(state);
                    let _ = cx.reply::<$call>(result);
                    return;
                }
            };
        }
        handle!(GetDesktopShellCapabilities, |_| Ok(DesktopShellCapabilities::SUPPORTED));
        handle!(UpsertTray, |UpsertTray(tray)| {
            valid_id(&tray.id)?;
            state.trays.insert(tray.id.clone(), tray);
            Ok(())
        });
        handle!(RemoveTray, |RemoveTray { id }| {
            valid_id(&id)?;
            state.trays.remove(&id);
            Ok(())
        });
        handle!(RegisterGlobalHotkey, |RegisterGlobalHotkey { id, chord }| {
            valid_id(&id)?;
            if state.hotkeys.contains_key(&id) || state.hotkeys.values().any(|active| *active == chord) {
                return Err(ModuleError::Busy);
            }
            state.hotkeys.insert(id, chord);
            Ok(())
        });
        handle!(UnregisterGlobalHotkey, |UnregisterGlobalHotkey { id }| {
            valid_id(&id)?;
            state.hotkeys.remove(&id);
            Ok(())
        });
        handle!(SetLaunchAtLogin, |SetLaunchAtLogin { enabled }| {
            state.launch_at_login = enabled;
            Ok(())
        });
        handle!(GetLaunchAtLogin, |_| Ok(state.launch_at_login));
        let _ = cx.reply_erased(Err(ModuleError::Unavailable));
    }

    fn shutdown(&mut self) {
        *self.state.lock().expect("mock desktop shell state") = State::default();
    }
}
