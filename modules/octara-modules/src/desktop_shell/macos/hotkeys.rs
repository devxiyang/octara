use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{NonNull, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use objc2::MainThreadMarker;
use octara::module::{ModuleDispatcher, ModuleError};
use octara::{Chord, Key, Modifiers};

use super::mac_modifiers;
use crate::desktop_shell::GlobalHotkeyPressed;

const SIGNATURE: u32 = u32::from_be_bytes(*b"ocDS");
const EVENT_NOT_HANDLED: i32 = -9874;
const EVENT_HOTKEY_EXISTS: i32 = -9878;

type EventPtr = *mut c_void;
type EventHandler = unsafe extern "C" fn(EventPtr, EventPtr, *mut c_void) -> i32;

#[repr(C)]
struct EventType {
    class: u32,
    kind: u32,
}

#[repr(C)]
#[derive(Default)]
struct HotkeyId {
    signature: u32,
    id: u32,
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> EventPtr;
    fn InstallEventHandler(
        target: EventPtr,
        callback: EventHandler,
        count: usize,
        types: *const EventType,
        context: *mut c_void,
        handler: *mut EventPtr,
    ) -> i32;
    fn RemoveEventHandler(handler: EventPtr) -> i32;
    fn RegisterEventHotKey(key: u32, modifiers: u32, id: HotkeyId, target: EventPtr, options: u32, hotkey: *mut EventPtr) -> i32;
    fn UnregisterEventHotKey(hotkey: EventPtr) -> i32;
    fn GetEventParameter(
        event: EventPtr,
        name: u32,
        expected_type: u32,
        found_type: *mut u32,
        buffer_size: usize,
        found_size: *mut usize,
        data: *mut c_void,
    ) -> i32;
}

struct Callback {
    dispatcher: ModuleDispatcher,
    ids: Mutex<HashMap<u32, String>>,
}

struct Registration {
    token: u32,
    handle: NonNull<c_void>,
}

pub(super) struct Hotkeys {
    _main: MainThreadMarker,
    context: Arc<Callback>,
    handler: NonNull<c_void>,
    registrations: HashMap<String, Registration>,
}

impl Hotkeys {
    pub(super) fn new(main: MainThreadMarker, dispatcher: ModuleDispatcher) -> Result<Self, ModuleError> {
        let context = Arc::new(Callback { dispatcher, ids: Mutex::default() });
        let mut handler = null_mut();
        let keyboard = EventType { class: u32::from_be_bytes(*b"keyb"), kind: 5 };
        // SAFETY: Carbon dispatches this handler on the application event loop.
        // The callback stays at a fixed address until the handler is removed.
        let result = unsafe {
            InstallEventHandler(GetApplicationEventTarget(), pressed, 1, &keyboard, Arc::as_ptr(&context).cast_mut().cast(), &mut handler)
        };
        check_status(result)?;
        let handler = NonNull::new(handler).ok_or(ModuleError::Unavailable)?;
        Ok(Self { _main: main, context, handler, registrations: HashMap::new() })
    }

    pub(super) fn register(&mut self, id: String, chord: Chord) -> Result<(), ModuleError> {
        if self.registrations.contains_key(&id) {
            return Err(ModuleError::Busy);
        }
        let (key, shifted) = unshift_key(chord.key);
        let key = virtual_key(key).ok_or_else(|| ModuleError::InvalidArgs("unsupported macOS global shortcut key".into()))?;
        let modifiers = carbon_modifiers(mac_modifiers(chord) | shifted);
        static NEXT_ID: AtomicU32 = AtomicU32::new(0);
        let token = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let mut handle = null_mut();
        // SAFETY: The application's event target and the initialized output pointer are valid.
        let result = unsafe {
            RegisterEventHotKey(key, modifiers, HotkeyId { signature: SIGNATURE, id: token }, GetApplicationEventTarget(), 1, &mut handle)
        };
        check_status(result)?;
        let handle = NonNull::new(handle).ok_or(ModuleError::Unavailable)?;
        self.context.ids.lock().expect("Carbon hotkey IDs").insert(token, id.clone());
        self.registrations.insert(id, Registration { token, handle });
        Ok(())
    }

    pub(super) fn unregister(&mut self, id: &str) -> Result<(), ModuleError> {
        if let Some(registration) = self.registrations.get(id) {
            // SAFETY: The handle belongs to the still-registered Carbon hotkey.
            check_status(unsafe { UnregisterEventHotKey(registration.handle.as_ptr()) })?;
            self.context.ids.lock().expect("Carbon hotkey IDs").remove(&registration.token);
            self.registrations.remove(id);
        }
        Ok(())
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        // SAFETY: All these references belong to this main-thread handler.
        // Remove delivery before releasing the callback context.
        unsafe {
            RemoveEventHandler(self.handler.as_ptr());
            for registration in self.registrations.values() {
                UnregisterEventHotKey(registration.handle.as_ptr());
            }
        }
    }
}

unsafe extern "C" fn pressed(_next: EventPtr, event: EventPtr, context: *mut c_void) -> i32 {
    let mut id = HotkeyId::default();
    // SAFETY: Carbon gives the callback a live event and the callback context
    // supplied at installation. HotkeyId has the SDK's C layout.
    let status = unsafe {
        GetEventParameter(
            event,
            u32::from_be_bytes(*b"----"),
            u32::from_be_bytes(*b"hkid"),
            null_mut(),
            size_of::<HotkeyId>(),
            null_mut(),
            (&mut id as *mut HotkeyId).cast(),
        )
    };
    if status != 0 || id.signature != SIGNATURE {
        return EVENT_NOT_HANDLED;
    }
    // SAFETY: The event handler's owner keeps Callback alive until the handler is removed.
    let callback = unsafe { &*context.cast::<Callback>() };
    let id = callback.ids.lock().ok().and_then(|ids| ids.get(&id.id).cloned());
    let Some(id) = id else { return EVENT_NOT_HANDLED };
    let dispatcher = callback.dispatcher.clone();
    let _ = dispatcher.emit(GlobalHotkeyPressed { id });
    0
}

fn check_status(status: i32) -> Result<(), ModuleError> {
    match status {
        0 => Ok(()),
        EVENT_HOTKEY_EXISTS => Err(ModuleError::Busy),
        _ => Err(ModuleError::Failed(format!("Carbon hotkey operation returned OSStatus {status}"))),
    }
}

fn carbon_modifiers(modifiers: Modifiers) -> u32 {
    [(Modifiers::META, 8), (Modifiers::SHIFT, 9), (Modifiers::ALT, 11), (Modifiers::CTRL, 12)]
        .into_iter()
        .filter(|(modifier, _)| modifiers.contains(*modifier))
        .fold(0, |bits, (_, shift)| bits | (1 << shift))
}

fn unshift_key(key: Key) -> (Key, Modifiers) {
    let Key::Char(ch) = key else { return (key, Modifiers::empty()) };
    const SHIFTED: &str = "~!@#$%^&*()_+{}|:\"<>?";
    const BASE: &str = "`1234567890-=[]\\;',./";
    if let Some((_, base)) = SHIFTED.chars().zip(BASE.chars()).find(|&(shifted, _)| shifted == ch) {
        (Key::Char(base), Modifiers::SHIFT)
    } else {
        (key, Modifiers::empty())
    }
}

fn virtual_key(key: Key) -> Option<u32> {
    // Carbon's kVK_ANSI_* constants identify physical keys by their US labels.
    const CHARACTERS: &[u8] = b"asdfhgzxcvbqwerty123465=97-80]ou[ip'ljk;\\,/nm.`";
    const ANSI_CODES: &[u8] = &[
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x11, 0x10, 0x12, 0x13, 0x14, 0x15, 0x16,
        0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20, 0x21, 0x22, 0x23, 0x27, 0x25, 0x26, 0x28, 0x29, 0x2a, 0x2b, 0x2c, 0x2d,
        0x2e, 0x2f, 0x32,
    ];
    const FUNCTION_KEYS: [u32; 20] =
        [0x7a, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6d, 0x67, 0x6f, 0x69, 0x6b, 0x71, 0x6a, 0x40, 0x4f, 0x50, 0x5a];
    let key = match key {
        Key::Char(ch) => {
            let (_, code) = CHARACTERS
                .iter()
                .copied()
                .zip(ANSI_CODES.iter().copied())
                .find(|(label, _)| char::from(*label) == ch.to_ascii_lowercase())?;
            u32::from(code)
        }
        Key::F(number) => *FUNCTION_KEYS.get(usize::from(number.checked_sub(1)?))?,
        Key::Enter => 0x24,
        Key::Tab => 0x30,
        Key::Space => 0x31,
        Key::Backspace => 0x33,
        Key::Escape => 0x35,
        Key::Home => 0x73,
        Key::PageUp => 0x74,
        Key::Delete => 0x75,
        Key::End => 0x77,
        Key::PageDown => 0x79,
        Key::Left => 0x7b,
        Key::Right => 0x7c,
        Key::Down => 0x7d,
        Key::Up => 0x7e,
        Key::Menu => return None,
    };
    Some(key)
}
