#![cfg(feature = "location")]
#![cfg(not(target_arch = "wasm32"))]

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use octara::module::{ModuleError, ModuleEvent, ModuleObservationKind};
use octara::{AppDefinition, WindowDefinition, WindowOptions};
use octara_inspect::replay::{Event, Replay, TraceRecorder};
use octara_inspect::{HeadlessDriver, Inspector};
use octara_modules::location::{
    Coordinates, GetCurrentLocation, GetLocationPermission, ID, LocationChanged, LocationHandle, LocationState, PermissionStatus, Position,
    RequestLocationPermission, StopLocationUpdates, WatchLocation, mock, module,
};

const FIRST_COORDINATES: Coordinates =
    Coordinates { latitude: 51.501274, longitude: -0.14164, horizontal_accuracy_meters: 6.537, unix_time_seconds: 1_799_860_041.187 };
const FIRST: Position = Position::new(FIRST_COORDINATES);
const SECOND: Position = Position::new(Coordinates { latitude: 51.543321, ..FIRST_COORDINATES });

#[test]
fn permissions_calls_and_position_events_are_redacted() {
    let location = mock().with_mock_permission_response(PermissionStatus::Denied);
    let control = location.mock_control().unwrap();
    control.set_position(FIRST).unwrap();
    let replay = Arc::new(Mutex::new(Replay::new([0; 2])));
    let recorded = replay.clone();
    let inspector = Inspector::default().with_trace_recorder(move |entry| recorded.lock().unwrap().record(entry));
    let mut driver = HeadlessDriver::default().with_inspector(inspector);
    driver.launch(AppDefinition::new().with_module(location)).unwrap();
    let (status, events) = driver
        .app_mut()
        .build(|build| {
            let status = build.env_key::<octara_modules::location::LocationHandleKey>().unwrap().state();
            let events = build.signal(Vec::new());
            build.on_module_event::<LocationChanged>(move |write, event| write.update(events, |events| events.push(event.0)));
            (status, events)
        })
        .unwrap();

    driver
        .app_mut()
        .update(|write| {
            assert_eq!(write.get(status).permission, PermissionStatus::NotDetermined);
            write.call_module(GetLocationPermission, |_, result| assert_eq!(result, Ok(PermissionStatus::NotDetermined)));
            write.call_module(GetCurrentLocation::default(), |_, result| assert_eq!(result, Err(ModuleError::PermissionDenied)));
            write.call_module(RequestLocationPermission, |_, result| assert_eq!(result, Ok(PermissionStatus::Denied)));
            write.call_module(RequestLocationPermission, |_, result| assert_eq!(result, Ok(PermissionStatus::Denied)));
            write.call_module(WatchLocation::default(), |_, result| assert_eq!(result, Err(ModuleError::PermissionDenied)));
        })
        .unwrap();
    control.set_permission(PermissionStatus::Granted).unwrap();
    driver.advance_to(Duration::from_millis(10)).unwrap();
    driver
        .app_mut()
        .update(|write| {
            assert_eq!(write.get(status), LocationState { permission: PermissionStatus::Granted, position: None });
            write.call_module(GetCurrentLocation::default(), |_, result| assert_eq!(result, Ok(FIRST)));
            write.call_module(WatchLocation::default(), |_, result| assert_eq!(result, Err(ModuleError::PermissionDenied)));
            write.call_module(WatchLocation::default(), |_, result| assert_eq!(result, Err(ModuleError::Busy)));
        })
        .unwrap();

    control.set_position(SECOND).unwrap();
    driver.advance_to(Duration::from_millis(20)).unwrap();
    driver
        .app_mut()
        .update(|write| {
            assert_eq!(write.get(status).position, Some(SECOND));
            let snapshots = write.get(events);
            assert!(snapshots.contains(&LocationState { permission: PermissionStatus::Granted, position: Some(FIRST) }));
            assert_eq!(snapshots.last().unwrap().position, Some(SECOND));
        })
        .unwrap();

    control.set_permission(PermissionStatus::Restricted).unwrap();
    driver.advance_to(Duration::from_millis(30)).unwrap();
    driver
        .app_mut()
        .update(|write| {
            assert_eq!(write.get(status), LocationState { permission: PermissionStatus::Restricted, position: None });
        })
        .unwrap();

    let replay = replay.lock().unwrap();
    for kind in [ModuleObservationKind::Call, ModuleObservationKind::Reply, ModuleObservationKind::Event] {
        assert!(replay.entries().iter().any(|entry| matches!(&entry.event, Event::Module(observation) if observation.kind == kind)));
    }
    for entry in replay.entries() {
        if let Event::Module(observation) = &entry.event {
            assert_eq!(observation.module, ID.0);
            assert_eq!(observation.payload.as_ref().and_then(|value| value.as_str()), Some("[REDACTED]"));
        }
    }
    let json = serde_json::to_string(&*replay).unwrap();
    for coordinate in [
        FIRST_COORDINATES.latitude,
        FIRST_COORDINATES.longitude,
        51.543321,
        FIRST_COORDINATES.horizontal_accuracy_meters,
        FIRST_COORDINATES.unix_time_seconds,
    ] {
        assert!(!json.contains(&coordinate.to_string()));
    }
}

#[test]
fn explicit_stop_and_scope_retirement_clear_live_positions() {
    let location = mock();
    let control = location.mock_control().unwrap();
    control.set_permission(PermissionStatus::Granted).unwrap();
    control.set_position(FIRST).unwrap();
    let mut driver = HeadlessDriver::default();
    let window = driver
        .launch(AppDefinition::new().with_module(location).window(WindowDefinition::new(WindowOptions::default(), |build| {
            build.spawn("location watch", |task| async move {
                let _ = task.call_module(WatchLocation::default()).await;
            });
        })))
        .unwrap()[0];
    let state = driver.app_mut().build(|build| build.env_key::<octara_modules::location::LocationHandleKey>().unwrap().state()).unwrap();
    driver.advance_to(Duration::from_millis(10)).unwrap();
    driver.app_mut().update(|write| assert_eq!(write.get(state).position, Some(FIRST))).unwrap();
    driver.app_mut().close_window(window).unwrap();
    control.set_position(SECOND).unwrap();
    driver.advance_to(Duration::from_millis(20)).unwrap();
    driver
        .app_mut()
        .update(|write| {
            assert_eq!(write.get(state).position, None);
            write.call_module(WatchLocation::default(), |_, result| assert_eq!(result, Ok(())));
        })
        .unwrap();
    driver.advance_to(Duration::from_millis(30)).unwrap();
    driver
        .app_mut()
        .update(|write| {
            assert_eq!(write.get(state).position, Some(SECOND));
            write.call_module(StopLocationUpdates, |_, result| assert_eq!(result, Ok(())));
        })
        .unwrap();
    driver.advance_to(Duration::from_millis(40)).unwrap();
    driver.app_mut().update(|write| assert_eq!(write.get(state).position, None)).unwrap();
    driver.app_mut().shutdown();
    assert_eq!(control.set_position(FIRST), Err(ModuleError::Cancelled));
}

#[test]
fn platform_location_is_unavailable_on_the_headless_host() {
    let mut driver = HeadlessDriver::default();
    driver.launch(AppDefinition::new().with_module(module())).unwrap();
    driver
        .app_mut()
        .update(|write| {
            write.call_module(GetLocationPermission, |_, result| assert_eq!(result, Ok(PermissionStatus::Unavailable)));
            write.call_module(RequestLocationPermission, |_, result| assert_eq!(result, Ok(PermissionStatus::Unavailable)));
            write.call_module(GetCurrentLocation::default(), |_, result| assert_eq!(result, Err(ModuleError::Unavailable)));
        })
        .unwrap();
}

#[test]
fn revocation_clears_the_signal_when_the_module_inbox_is_full() {
    #[derive(Clone)]
    struct FillInbox;

    impl ModuleEvent for FillInbox {
        const MODULE: octara::module::ModuleId = ID;
        const EVENT: &'static str = "fill_inbox";
    }

    let location = mock();
    let control = location.mock_control().unwrap();
    control.set_permission(PermissionStatus::Granted).unwrap();
    control.set_position(FIRST).unwrap();
    let mut driver = HeadlessDriver::default();
    driver.launch(AppDefinition::new().with_module(location)).unwrap();
    let state = driver.app_mut().build(|build| build.env_key::<octara_modules::location::LocationHandleKey>().unwrap().state()).unwrap();
    driver
        .app_mut()
        .update(|write| {
            write.call_module(WatchLocation::default(), |_, result| assert_eq!(result, Err(ModuleError::PermissionDenied)));
        })
        .unwrap();
    driver.advance_to(Duration::from_millis(10)).unwrap();
    driver.app_mut().update(|write| assert_eq!(write.get(state).position, Some(FIRST))).unwrap();

    let dispatcher = driver.app().runtime().module_dispatcher();
    while dispatcher.emit(FillInbox).is_ok() {}
    control.set_permission(PermissionStatus::Denied).unwrap();
    driver.advance_to(Duration::from_millis(20)).unwrap();
    driver
        .app_mut()
        .update(|write| {
            assert_eq!(write.get(state), LocationState { permission: PermissionStatus::Denied, position: None });
        })
        .unwrap();
}
