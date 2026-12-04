#![cfg(feature = "network")]
#![cfg(not(target_arch = "wasm32"))]

use std::time::Duration;

use octara::module::ModuleError;
use octara::{AppDefinition, WindowDefinition, WindowOptions};
use octara_inspect::HeadlessDriver;
use octara_modules::network::{GetNetworkStatus, NetworkHandle, NetworkKind, NetworkStatus, NetworkStatusChanged, mock, module};

const WIFI: NetworkStatus = NetworkStatus { online: true, kind: NetworkKind::Wifi, expensive: false, constrained: false };
const CELLULAR: NetworkStatus = NetworkStatus { online: true, kind: NetworkKind::Cellular, expensive: true, constrained: true };

#[test]
fn status_events_and_signal_writes_share_the_headless_cycle() {
    let monitor = mock();
    monitor.set_status(WIFI).unwrap();
    let control = monitor.control();
    let mut driver = HeadlessDriver::default();
    driver.launch(AppDefinition::new().with_module(monitor)).unwrap();

    let (status, events) = driver
        .app_mut()
        .build(|build| {
            let status = build.env_key::<octara_modules::network::NetworkHandleKey>().unwrap().status();
            assert_eq!(build.sample(status), WIFI);
            let events = build.signal(Vec::new());
            build.on_module_event::<NetworkStatusChanged>(move |write, event| {
                assert_eq!(write.get(status), event.0);
                let time = write.now();
                write.update(events, |events| events.push((time, event.0)));
            });
            (status, events)
        })
        .unwrap();
    driver
        .app_mut()
        .update(|write| {
            write.call_module(GetNetworkStatus, |_, reply| assert_eq!(reply, Ok(WIFI)));
        })
        .unwrap();

    control.set_status(WIFI).unwrap();
    control.set_status(CELLULAR).unwrap();
    control.set_status(CELLULAR).unwrap();
    control.set_status(NetworkStatus::default()).unwrap();

    let at = Duration::from_millis(190);
    driver.advance_to(at).unwrap();
    driver
        .app_mut()
        .update(|write| {
            assert_eq!(write.get(status), NetworkStatus::default());
            assert_eq!(write.get(events), [(at, CELLULAR), (at, NetworkStatus::default())]);
            write.call_module(GetNetworkStatus, |_, reply| assert_eq!(reply, Ok(NetworkStatus::default())));
        })
        .unwrap();
    driver.app_mut().shutdown();
    assert_eq!(control.set_status(WIFI), Err(ModuleError::Cancelled));
}

#[test]
fn closed_window_subscriptions_stop_receiving_network_events() {
    let monitor = mock();
    let control = monitor.control();
    let mut driver = HeadlessDriver::default();
    let window = driver
        .launch(AppDefinition::new().with_module(monitor).window(WindowDefinition::new(WindowOptions::default(), |build| {
            assert!(build.env_key::<octara_modules::network::NetworkHandleKey>().is_some());
            build.on_module_event::<NetworkStatusChanged>(|_, _| panic!("the window scope already retired"));
        })))
        .unwrap()[0];
    driver.app_mut().close_window(window).unwrap();
    control.set_status(WIFI).unwrap();
    driver.advance_to(Duration::from_millis(15)).unwrap();
    driver
        .app_mut()
        .update(|write| {
            write.call_module(GetNetworkStatus, |_, reply| assert_eq!(reply, Ok(WIFI)));
        })
        .unwrap();
}

#[test]
fn platform_monitor_needs_a_supported_host() {
    let mut driver = HeadlessDriver::default();
    driver.launch(AppDefinition::new().with_module(module())).unwrap();
    driver
        .app_mut()
        .update(|write| {
            write.call_module(GetNetworkStatus, |_, reply| assert_eq!(reply, Err(ModuleError::Unavailable)));
        })
        .unwrap();
}
