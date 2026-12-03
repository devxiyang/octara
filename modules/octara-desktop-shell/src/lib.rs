//! Desktop tray icons, global hotkeys, and launch-at-login registration.
//!
//! Install [module] and call the operations through Octara's module SPI. Send
//! [UpsertTray] again after a reactive menu changes. On Linux, use
//! [module_with_options] with the application's desktop ID when it differs
//! from the executable name.
//!
//! The platform backend exposes these capabilities on macOS and Linux.
//! Install [mock] for deterministic headless calls and event injection.

use std::any::Any;
use std::sync::Arc;

use octara::module::{
    CallTicket, HostSurfaceKind, ModuleCall, ModuleCallCx, ModuleError, ModuleEvent, ModuleId, ModuleInstallCx, OctaraModule,
};
use octara::{Chord, Menu};

#[cfg(all(feature = "platform", target_os = "linux"))]
mod linux;
#[cfg(all(feature = "platform", target_os = "macos"))]
mod macos;
mod mock;

pub use mock::{MockDesktopShell, MockDesktopShellHandle};

pub const ID: ModuleId = ModuleId("octara.desktop_shell");

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayIcon {
    /// A monochrome icon that adapts to the macOS menu bar appearance.
    TemplatePng(Arc<[u8]>),
    RgbaPng(Arc<[u8]>),
}

impl TrayIcon {
    #[cfg(all(feature = "platform", any(target_os = "macos", target_os = "linux")))]
    fn bytes(&self) -> &[u8] {
        match self {
            Self::TemplatePng(bytes) | Self::RgbaPng(bytes) => bytes,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayConfig {
    pub id: String,
    pub title: Option<String>,
    pub tooltip: Option<String>,
    pub icon: Option<TrayIcon>,
    pub menu: Option<Menu>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpsertTray(pub TrayConfig);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoveTray {
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisterGlobalHotkey {
    pub id: String,
    pub chord: Chord,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnregisterGlobalHotkey {
    pub id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetLaunchAtLogin {
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GetLaunchAtLogin;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GetDesktopShellCapabilities;

/// Features supplied by the current backend. The desktop session can still
/// decline a specific operation, for example when its shortcut portal is absent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DesktopShellCapabilities {
    pub tray: bool,
    pub global_hotkeys: bool,
    pub launch_at_login: bool,
}

impl DesktopShellCapabilities {
    const SUPPORTED: Self = Self { tray: true, global_hotkeys: true, launch_at_login: true };
}

macro_rules! calls {
    ($($call:ident => $name:literal, $output:ty;)*) => {
        $(
            impl ModuleCall for $call {
                const MODULE: ModuleId = ID;
                const METHOD: &'static str = $name;
                type Output = $output;
            }
        )*
    };
}

calls! {
    UpsertTray => "upsert_tray", ();
    RemoveTray => "remove_tray", ();
    RegisterGlobalHotkey => "register_global_hotkey", ();
    UnregisterGlobalHotkey => "unregister_global_hotkey", ();
    SetLaunchAtLogin => "set_launch_at_login", ();
    GetLaunchAtLogin => "get_launch_at_login", bool;
    GetDesktopShellCapabilities => "get_capabilities", DesktopShellCapabilities;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayClicked {
    pub id: String,
}

impl ModuleEvent for TrayClicked {
    const MODULE: ModuleId = ID;
    const EVENT: &'static str = "tray_clicked";
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayMenuSelected {
    pub tray_id: String,
    pub item_id: String,
}

impl ModuleEvent for TrayMenuSelected {
    const MODULE: ModuleId = ID;
    const EVENT: &'static str = "tray_menu_selected";
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlobalHotkeyPressed {
    pub id: String,
}

impl ModuleEvent for GlobalHotkeyPressed {
    const MODULE: ModuleId = ID;
    const EVENT: &'static str = "global_hotkey_pressed";
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DesktopShellOptions {
    /// Desktop entry ID used for the Linux autostart file. Defaults to the
    /// current executable filename. Supply the stable ID of a packaged app.
    pub application_id: Option<String>,
}

pub fn module() -> impl OctaraModule {
    module_with_options(DesktopShellOptions::default())
}

pub fn module_with_options(_options: DesktopShellOptions) -> impl OctaraModule {
    DesktopShell {
        #[cfg(all(feature = "platform", target_os = "linux"))]
        linux: linux::Desktop::new(_options),
        #[cfg(all(feature = "platform", target_os = "macos"))]
        macos: macos::Desktop::default(),
    }
}

/// Installs deterministic tray, hotkey, and startup state. Disable the
/// default features to use this backend without platform bindings.
pub fn mock() -> MockDesktopShell {
    MockDesktopShell::default()
}

struct DesktopShell {
    #[cfg(all(feature = "platform", target_os = "linux"))]
    linux: linux::Desktop,
    #[cfg(all(feature = "platform", target_os = "macos"))]
    macos: macos::Desktop,
}

fn supports_host(host: HostSurfaceKind) -> bool {
    (cfg!(all(feature = "platform", target_os = "macos")) && host == HostSurfaceKind::MacOs)
        || (cfg!(all(feature = "platform", target_os = "linux")) && host == HostSurfaceKind::Linux)
}

impl OctaraModule for DesktopShell {
    fn id(&self) -> ModuleId {
        ID
    }

    fn install(&mut self, _cx: &mut ModuleInstallCx<'_>) -> Result<(), ModuleError> {
        #[cfg(all(feature = "platform", target_os = "linux"))]
        if supports_host(_cx.host_kind()) {
            self.linux.install(_cx);
        }
        Ok(())
    }

    fn call(&mut self, _ticket: CallTicket, request: Box<dyn Any>, cx: &mut ModuleCallCx<'_>) {
        let available = supports_host(cx.host_kind());
        if request.is::<GetDesktopShellCapabilities>() {
            let capabilities = if available { DesktopShellCapabilities::SUPPORTED } else { DesktopShellCapabilities::default() };
            let _ = cx.reply::<GetDesktopShellCapabilities>(Ok(capabilities));
        } else if !available {
            let _ = cx.reply_erased(Err(ModuleError::Unavailable));
        } else {
            #[cfg(all(feature = "platform", target_os = "macos"))]
            self.macos.call(request, cx);
            #[cfg(all(feature = "platform", target_os = "linux"))]
            self.linux.call(_ticket, request, cx);
        }
    }

    fn shutdown(&mut self) {
        #[cfg(all(feature = "platform", target_os = "macos"))]
        self.macos.shutdown();
        #[cfg(all(feature = "platform", target_os = "linux"))]
        self.linux.shutdown();
    }
}

fn valid_id(id: &str) -> Result<(), ModuleError> {
    if id.is_empty() || id.chars().any(char::is_control) {
        return Err(ModuleError::InvalidArgs("desktop shell IDs must be nonempty and contain no control characters".into()));
    }
    Ok(())
}
