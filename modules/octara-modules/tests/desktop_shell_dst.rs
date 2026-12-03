#![cfg(feature = "desktop-shell")]
#![cfg(not(target_arch = "wasm32"))]

use std::time::Duration;

use octara::module::ModuleError;
use octara::{AppDefinition, Chord, Menu, MenuItem, WindowDefinition, WindowOptions};
use octara_inspect::HeadlessDriver;
use octara_modules::desktop_shell::{
    DesktopShellCapabilities, GetDesktopShellCapabilities, GetLaunchAtLogin, GlobalHotkeyPressed, RegisterGlobalHotkey, RemoveTray,
    SetLaunchAtLogin, TrayClicked, TrayConfig, TrayMenuSelected, UnregisterGlobalHotkey, UpsertTray, mock, module,
};

fn tray(active: &str) -> TrayConfig {
    let action = |id: &str, enabled| MenuItem::Action { id: id.into(), label: id.into(), enabled, checked: Some(true), shortcut: None };
    TrayConfig {
        id: "main".into(),
        title: Some("Octara".into()),
        tooltip: None,
        icon: None,
        menu: Some(Menu {
            name: "Tray".into(),
            items: vec![
                action(active, true),
                MenuItem::Separator,
                MenuItem::Submenu { menu: Menu { name: "Nested".into(), items: vec![action("nested", true)] }, enabled: false },
            ],
        }),
    }
}

#[test]
fn mock_tray_updates_and_hotkeys_deliver_through_runtime_ingress() {
    let backend = mock();
    let handle = backend.handle();
    assert_eq!(handle.trigger_tray_click("main"), Err(ModuleError::Unavailable));
    let mut driver = HeadlessDriver::default();
    driver.launch(AppDefinition::new().with_module(backend)).unwrap();
    let events = driver
        .app_mut()
        .build(|build| {
            let events = build.signal(Vec::new());
            build.on_module_event::<TrayClicked>(move |w, click| {
                let at = w.now();
                w.update(events, |events| events.push((at, format!("click:{}", click.id))));
            });
            build.on_module_event::<TrayMenuSelected>(move |w, selection| {
                let at = w.now();
                w.update(events, |events| events.push((at, format!("menu:{}:{}", selection.tray_id, selection.item_id))));
            });
            build.on_module_event::<GlobalHotkeyPressed>(move |w, hotkey| {
                let at = w.now();
                w.update(events, |events| events.push((at, format!("key:{}", hotkey.id))));
            });
            events
        })
        .unwrap();
    let chord: Chord = "mod+shift+k".parse().unwrap();
    driver
        .app_mut()
        .update(|w| {
            w.call_module(GetDesktopShellCapabilities, |_, result| {
                assert_eq!(result, Ok(DesktopShellCapabilities { tray: true, global_hotkeys: true, launch_at_login: true }));
            });
            w.call_module(UpsertTray(tray("open")), |_, result| assert_eq!(result, Ok(())));
            w.call_module(RegisterGlobalHotkey { id: "summon".into(), chord }, |_, result| assert_eq!(result, Ok(())));
            w.call_module(RegisterGlobalHotkey { id: "another".into(), chord }, |_, result| assert_eq!(result, Err(ModuleError::Busy)));
            w.call_module(SetLaunchAtLogin { enabled: true }, |_, result| assert_eq!(result, Ok(())));
            w.call_module(GetLaunchAtLogin, |_, result| assert_eq!(result, Ok(true)));
        })
        .unwrap();
    assert!(matches!(handle.trigger_tray_menu("main", "nested"), Err(ModuleError::InvalidArgs(_))));
    handle.trigger_tray_click("main").unwrap();
    handle.trigger_tray_menu("main", "open").unwrap();
    handle.trigger_hotkey("summon").unwrap();

    let at = Duration::from_millis(40);
    driver.advance_to(at).unwrap();
    driver
        .app_mut()
        .update(|w| {
            assert_eq!(w.get(events), [(at, "click:main".into()), (at, "menu:main:open".into()), (at, "key:summon".into())]);
            w.call_module(UpsertTray(tray("close")), |_, result| assert_eq!(result, Ok(())));
            w.call_module(UnregisterGlobalHotkey { id: "summon".into() }, |_, result| assert_eq!(result, Ok(())));
            w.call_module(SetLaunchAtLogin { enabled: false }, |_, result| assert_eq!(result, Ok(())));
            w.call_module(GetLaunchAtLogin, |_, result| assert_eq!(result, Ok(false)));
        })
        .unwrap();
    assert!(matches!(handle.trigger_tray_menu("main", "open"), Err(ModuleError::InvalidArgs(_))));
    assert!(matches!(handle.trigger_hotkey("summon"), Err(ModuleError::InvalidArgs(_))));
    handle.trigger_tray_menu("main", "close").unwrap();
    let after_update = Duration::from_millis(100);
    driver.advance_to(after_update).unwrap();
    driver
        .app_mut()
        .update(|w| {
            assert_eq!(w.get(events)[3], (after_update, "menu:main:close".into()));
            w.call_module(RemoveTray { id: "main".into() }, |_, result| assert_eq!(result, Ok(())));
        })
        .unwrap();
    assert!(matches!(handle.trigger_tray_click("main"), Err(ModuleError::InvalidArgs(_))));
    driver.app_mut().shutdown();
    assert_eq!(handle.trigger_tray_click("main"), Err(ModuleError::Unavailable));
}

#[test]
fn desktop_events_skip_retired_scopes() {
    let backend = mock();
    let handle = backend.handle();
    let mut driver = HeadlessDriver::default();
    let windows = driver
        .launch(AppDefinition::new().with_module(backend).window(WindowDefinition::new(WindowOptions::default(), |build| {
            build.on_module_event::<TrayClicked>(|_, _| panic!("the window already closed"));
        })))
        .unwrap();
    driver.app_mut().update(|w| w.notify_module(UpsertTray(tray("open")))).unwrap();
    driver.app_mut().close_window(windows[0]).unwrap();
    handle.trigger_tray_click("main").unwrap();
    driver.advance_to(Duration::from_millis(1)).unwrap();
}

#[test]
fn desktop_platform_module_reports_unsupported_headless_capabilities() {
    let mut driver = HeadlessDriver::default();
    driver.launch(AppDefinition::new().with_module(module())).unwrap();
    driver
        .app_mut()
        .update(|w| {
            w.call_module(GetDesktopShellCapabilities, |_, result| assert_eq!(result, Ok(DesktopShellCapabilities::default())));
            w.call_module(UpsertTray(tray("open")), |_, result| assert_eq!(result, Err(ModuleError::Unavailable)));
            w.call_module(GetLaunchAtLogin, |_, result| assert_eq!(result, Err(ModuleError::Unavailable)));
        })
        .unwrap();
}
