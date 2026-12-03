mod hotkeys;

use std::cell::OnceCell;
use std::collections::HashMap;

use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, extern_class, extern_methods, msg_send, sel,
};
use objc2_app_kit::{
    NSCellImagePosition, NSEventModifierFlags, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusBarButton, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{NSData, NSPoint, NSString};
use octara::module::ModuleDispatcher;
use octara::{Key, MenuItem, Modifiers};

use super::*;
use hotkeys::Hotkeys;

#[derive(Default)]
pub(super) struct Desktop {
    trays: HashMap<String, Tray>,
    hotkeys: Option<Hotkeys>,
}

impl Desktop {
    pub(super) fn call(&mut self, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        let Some(main) = MainThreadMarker::new() else {
            let _ = cx.reply_erased(Err(ModuleError::Unavailable));
            return;
        };
        let dispatcher = cx.dispatcher();
        macro_rules! handle {
            ($call:ident, $apply:expr) => {
                if request.is::<$call>() {
                    let result = cx.downcast::<$call>(request).and_then($apply);
                    let _ = cx.reply::<$call>(result);
                    return;
                }
            };
        }
        handle!(UpsertTray, |UpsertTray(config)| self.upsert(config, main, dispatcher));
        handle!(RemoveTray, |RemoveTray { id }| {
            valid_id(&id)?;
            self.trays.remove(&id);
            Ok(())
        });
        handle!(RegisterGlobalHotkey, |RegisterGlobalHotkey { id, chord }| {
            valid_id(&id)?;
            if self.hotkeys.is_none() {
                self.hotkeys = Some(Hotkeys::new(main, dispatcher)?);
            }
            self.hotkeys.as_mut().expect("installed hotkey handler").register(id, chord)
        });
        handle!(UnregisterGlobalHotkey, |UnregisterGlobalHotkey { id }| {
            valid_id(&id)?;
            if let Some(hotkeys) = self.hotkeys.as_mut() {
                hotkeys.unregister(&id)?;
            }
            Ok(())
        });
        handle!(SetLaunchAtLogin, |SetLaunchAtLogin { enabled }| set_launch_at_login(enabled));
        handle!(GetLaunchAtLogin, |_| Ok(login_service()?.status() == LoginStatus::ENABLED));
        let _ = cx.reply_erased(Err(ModuleError::Unavailable));
    }

    fn upsert(&mut self, config: TrayConfig, main: MainThreadMarker, dispatcher: ModuleDispatcher) -> Result<(), ModuleError> {
        valid_id(&config.id)?;
        let image = config.icon.as_ref().map(load_icon).transpose()?;
        if let Some(tray) = self.trays.get_mut(&config.id) {
            return tray.update(config, image.as_deref(), main, dispatcher);
        }
        let bar = NSStatusBar::systemStatusBar();
        let item = bar.statusItemWithLength(NSVariableStatusItemLength);
        let mut tray = Tray { item, target: None };
        let id = config.id.clone();
        tray.update(config, image.as_deref(), main, dispatcher)?;
        self.trays.insert(id, tray);
        Ok(())
    }

    pub(super) fn shutdown(&mut self) {
        self.trays.clear();
        self.hotkeys.take();
    }
}

struct Tray {
    item: Retained<NSStatusItem>,
    target: Option<Retained<TrayTarget>>,
}

impl Tray {
    fn update(
        &mut self,
        config: TrayConfig,
        image: Option<&NSImage>,
        main: MainThreadMarker,
        dispatcher: ModuleDispatcher,
    ) -> Result<(), ModuleError> {
        let button = self.item.button(main).ok_or(ModuleError::Unavailable)?;
        let title = config.title.as_deref().unwrap_or(if image.is_some() { "" } else { &config.id });
        button.setTitle(&NSString::from_str(title));
        button.setImage(image);
        button.setImagePosition(if title.is_empty() { NSCellImagePosition::ImageOnly } else { NSCellImagePosition::ImageLeft });
        button.setToolTip(config.tooltip.as_deref().map(NSString::from_str).as_deref());

        let target = TrayTarget::alloc(main).set_ivars(TrayActions { dispatcher, id: config.id, menu: OnceCell::new() });
        // SAFETY: TrayTarget's ivars are initialized and NSObject provides init.
        let target: Retained<TrayTarget> = unsafe { msg_send![super(target), init] };
        if let Some(menu) = config.menu {
            let _ = target.ivars().menu.set(build_menu(main, &menu, &target));
        }
        // SAFETY: Tray owns the target while the button can send its declared selector.
        unsafe {
            button.setTarget(Some(&target));
            button.setAction(Some(sel!(activateTray:)));
        }
        self.cancel_menu_tracking();
        self.target = Some(target);
        Ok(())
    }

    fn cancel_menu_tracking(&self) {
        if let Some(menu) = self.target.as_deref().and_then(|target| target.ivars().menu.get()) {
            menu.cancelTracking();
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if let Some(main) = MainThreadMarker::new() {
            self.cancel_menu_tracking();
            if let Some(button) = self.item.button(main) {
                // SAFETY: A cleared action and target cannot be invoked.
                unsafe {
                    button.setAction(None);
                    button.setTarget(None);
                }
            }
            NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
        }
    }
}

struct TrayActions {
    dispatcher: ModuleDispatcher,
    id: String,
    menu: OnceCell<Retained<NSMenu>>,
}

define_class!(
    // SAFETY: This NSObject subclass is only accessed through AppKit on the main thread.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OctaraDesktopShellTrayTarget"]
    #[ivars = TrayActions]
    struct TrayTarget;

    impl TrayTarget {
        #[unsafe(method(activateTray:))]
        fn activate_tray(&self, button: &NSStatusBarButton) {
            // AppKit can run the event loop while tracking a menu. Retain the
            // target and its menu even if a subsequent upsert replaces them.
            let target = self.retain();
            let button = button.retain();
            let actions = target.ivars();
            let _ = actions.dispatcher.emit(TrayClicked { id: actions.id.clone() });
            if let Some(menu) = actions.menu.get() {
                let y = if button.isFlipped() { button.bounds().size.height } else { 0.0 };
                menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(0.0, y), Some(&button));
            }
        }

        #[unsafe(method(pickTrayItem:))]
        fn pick_item(&self, item: &NSMenuItem) {
            let Some(id) = item.representedObject().and_then(|item| item.downcast::<NSString>().ok()) else { return };
            let actions = self.ivars();
            let _ = actions.dispatcher.emit(TrayMenuSelected { tray_id: actions.id.clone(), item_id: id.to_string() });
        }
    }
);

fn build_menu(main: MainThreadMarker, menu: &Menu, target: &TrayTarget) -> Retained<NSMenu> {
    let native = NSMenu::initWithTitle(NSMenu::alloc(main), &NSString::from_str(&menu.name));
    native.setAutoenablesItems(false);
    for item in &menu.items {
        let native_item = match item {
            MenuItem::Separator => NSMenuItem::separatorItem(main),
            MenuItem::Action { id, label, enabled, checked, shortcut } => {
                let equivalent = shortcut.as_deref().and_then(|text| text.parse::<Chord>().ok()).and_then(key_equivalent);
                let (key, flags) =
                    equivalent.map_or_else(|| (String::new(), NSEventModifierFlags::empty()), |(key, flags)| (key.to_string(), flags));
                // SAFETY: The selector and its target match the declared NSMenuItem action.
                let native_item = unsafe {
                    let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(main),
                        &NSString::from_str(label),
                        Some(sel!(pickTrayItem:)),
                        &NSString::from_str(&key),
                    );
                    item.setTarget(Some(target));
                    item.setRepresentedObject(Some(&NSString::from_str(id)));
                    item
                };
                native_item.setKeyEquivalentModifierMask(flags);
                native_item.setEnabled(*enabled);
                if let Some(checked) = checked {
                    native_item.setState(isize::from(*checked));
                }
                native_item
            }
            MenuItem::Submenu { menu, enabled } => {
                // SAFETY: This item has a submenu and no target or selector.
                let native_item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(main),
                        &NSString::from_str(&menu.name),
                        None,
                        &NSString::from_str(""),
                    )
                };
                native_item.setSubmenu(Some(&build_menu(main, menu, target)));
                native_item.setEnabled(*enabled);
                native_item
            }
        };
        native.addItem(&native_item);
    }
    native
}

fn key_equivalent(chord: Chord) -> Option<(char, NSEventModifierFlags)> {
    let key = match chord.key {
        Key::Char(key) => key,
        Key::Enter => '\r',
        Key::Tab => '\t',
        Key::Escape => '\u{1b}',
        Key::Backspace => '\u{8}',
        Key::Delete => '\u{f728}',
        Key::Space => ' ',
        Key::Up => '\u{f700}',
        Key::Down => '\u{f701}',
        Key::Left => '\u{f702}',
        Key::Right => '\u{f703}',
        Key::Home => '\u{f729}',
        Key::End => '\u{f72b}',
        Key::PageUp => '\u{f72c}',
        Key::PageDown => '\u{f72d}',
        Key::F(number) => char::from_u32(0xf703 + u32::from(number))?,
        Key::Menu => return None,
    };
    let modifiers = mac_modifiers(chord);
    let flags = [
        (Modifiers::META, NSEventModifierFlags::Command),
        (Modifiers::SHIFT, NSEventModifierFlags::Shift),
        (Modifiers::CTRL, NSEventModifierFlags::Control),
        (Modifiers::ALT, NSEventModifierFlags::Option),
    ]
    .into_iter()
    .filter(|(modifier, _)| modifiers.contains(*modifier))
    .fold(NSEventModifierFlags::empty(), |mask, (_, flag)| mask | flag);
    Some((key, flags))
}

fn mac_modifiers(chord: Chord) -> Modifiers {
    if chord.platform_mod { chord.modifiers | Modifiers::META } else { chord.modifiers }
}

fn load_icon(icon: &TrayIcon) -> Result<Retained<NSImage>, ModuleError> {
    let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(icon.bytes()))
        .ok_or_else(|| ModuleError::InvalidArgs("tray icon could not be decoded".into()))?;
    image.setTemplate(matches!(icon, TrayIcon::TemplatePng(_)));
    Ok(image)
}

#[link(name = "ServiceManagement", kind = "framework")]
unsafe extern "C" {}

extern_class!(
    // SAFETY: ServiceManagement declares SMAppService as an NSObject subclass.
    #[unsafe(super(NSObject))]
    struct SMAppService;
);

#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct LoginStatus(isize);

impl LoginStatus {
    const NOT_REGISTERED: Self = Self(0);
    const ENABLED: Self = Self(1);
    const REQUIRES_APPROVAL: Self = Self(2);
    const NOT_FOUND: Self = Self(3);
}

// SAFETY: SMAppServiceStatus is an NSInteger enum.
unsafe impl objc2::Encode for LoginStatus {
    const ENCODING: objc2::Encoding = isize::ENCODING;
}

impl SMAppService {
    extern_methods!(
        #[unsafe(method(mainAppService))]
        #[unsafe(method_family = none)]
        fn main_app_service() -> Option<Retained<Self>>;

        #[unsafe(method(status))]
        #[unsafe(method_family = none)]
        fn status(&self) -> LoginStatus;

        #[unsafe(method(registerAndReturnError:))]
        #[unsafe(method_family = none)]
        unsafe fn register(&self, error: *mut *mut objc2_foundation::NSError) -> Bool;

        #[unsafe(method(unregisterAndReturnError:))]
        #[unsafe(method_family = none)]
        unsafe fn unregister(&self, error: *mut *mut objc2_foundation::NSError) -> Bool;
    );
}

fn login_service() -> Result<Retained<SMAppService>, ModuleError> {
    SMAppService::main_app_service().filter(|service| service.status() != LoginStatus::NOT_FOUND).ok_or(ModuleError::Unavailable)
}

fn set_launch_at_login(enabled: bool) -> Result<(), ModuleError> {
    let service = login_service()?;
    let status = service.status();
    if (enabled && status == LoginStatus::ENABLED) || (!enabled && status == LoginStatus::NOT_REGISTERED) {
        return Ok(());
    }
    // SAFETY: Both selectors accept a null out-error pointer.
    let success = unsafe { if enabled { service.register(std::ptr::null_mut()) } else { service.unregister(std::ptr::null_mut()) } };
    if enabled && service.status() == LoginStatus::REQUIRES_APPROVAL {
        return Err(ModuleError::PermissionDenied);
    }
    if success.as_bool() { Ok(()) } else { Err(ModuleError::Failed("ServiceManagement could not update the login item".into())) }
}
