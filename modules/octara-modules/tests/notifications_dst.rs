#![cfg(feature = "notifications")]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use octara::module::{ModuleError, ModuleObservationKind};
use octara::{AppDefinition, UrlSource, WindowDefinition, WindowOptions, hstack};
use octara_inspect::HeadlessDriver;
use octara_modules::notifications::{
    CancelAllNotifications, CancelNotification, DEEP_LINK_DATA_KEY, GetNotificationPermission, ID, LocalNotification, NotificationTapped,
    PermissionStatus, RegisterRemotePush, RemotePushToken, RequestNotificationPermission, ScheduleNotification, mock, module,
};

const PRIVATE_LINK: &str = "octara://notifications/private-thread";
const PRIVATE_BODY: &str = "private notification text";
const PRIVATE_TOKEN: &[u8] = b"private push token";

fn notification(id: &str, delay: u64) -> LocalNotification {
    let mut notification = LocalNotification::new(id, "New message");
    notification.body = Some(PRIVATE_BODY.into());
    notification.data.insert(DEEP_LINK_DATA_KEY.into(), PRIVATE_LINK.into());
    notification.deliver_after = Some(Duration::from_secs(delay));
    notification
}

#[test]
fn timed_tap_routes_the_action_and_open_url_in_one_cycle_and_preserves_privacy() {
    let mut driver = HeadlessDriver::default();
    let controller = mock();
    controller.set_push_token(Some(RemotePushToken::Mock(PRIVATE_TOKEN.to_vec())));
    let log = Arc::new(Mutex::new(Vec::new()));
    let events = log.clone();
    let routes = log.clone();
    driver
        .launch(AppDefinition::new().with_module(controller.clone()).window(WindowDefinition::new(WindowOptions::default(), move |cx| {
            let events = events.clone();
            cx.on_module_event::<NotificationTapped>(move |_, event| {
                assert_eq!(event.id, "ready");
                assert_eq!(event.action_id.as_deref(), Some("reply"));
                assert_eq!(event.data[DEEP_LINK_DATA_KEY], PRIVATE_LINK);
                events.lock().unwrap().push("tap");
            });
            let routes = routes.clone();
            cx.on_open_url(move |_, url| {
                assert_eq!(url.as_str(), PRIVATE_LINK);
                assert_eq!(url.source(), UrlSource::Platform);
                routes.lock().unwrap().push("route");
                true
            });
            hstack()
        })))
        .unwrap();

    let observations = Arc::new(Mutex::new(Vec::new()));
    let observed = observations.clone();
    driver.app_mut().runtime_mut().set_module_observer(Some(Box::new(move |record| observed.lock().unwrap().push(record))));
    driver
        .app_mut()
        .update(|w| {
            w.call_module(GetNotificationPermission, |_, result| assert_eq!(result, Ok(PermissionStatus::NotDetermined)));
            w.call_module(ScheduleNotification(notification("denied", 0)), |_, result| {
                assert_eq!(result, Err(ModuleError::PermissionDenied))
            });
            w.call_module(RequestNotificationPermission, |_, result| assert_eq!(result, Ok(PermissionStatus::Granted)));
            w.call_module(ScheduleNotification(notification("ready", 2)), |_, result| assert_eq!(result, Ok(())));
            w.call_module(RegisterRemotePush, |_, result| assert_eq!(result, Ok(RemotePushToken::Mock(PRIVATE_TOKEN.to_vec()))));
        })
        .unwrap();

    driver.advance_to(Duration::from_millis(1999)).unwrap();
    assert!(!controller.tap("ready").unwrap());
    driver.advance_to(Duration::from_secs(2)).unwrap();
    assert!(controller.tap_action("ready", Some("reply".into())).unwrap());
    assert!(log.lock().unwrap().is_empty());
    let tap_cycle = driver.advance_to(Duration::from_secs(2)).unwrap();
    assert!(tap_cycle.delivered && tap_cycle.handled);
    assert_eq!(*log.lock().unwrap(), ["tap", "route"]);

    let observations = observations.lock().unwrap();
    let private: Vec<_> = observations
        .iter()
        .filter(|record| record.module == ID.0 && matches!(record.name.as_str(), "schedule" | "register_remote_push" | "tapped"))
        .collect();
    assert_eq!(private.len(), 7);
    assert_eq!(private.last().unwrap().kind, ModuleObservationKind::Event);
    for record in private {
        assert_eq!(record.payload.as_ref().and_then(|payload| payload.as_str()), Some("[REDACTED]"));
    }
}

#[test]
fn replacement_and_cancellation_use_the_virtual_deadline() {
    let mut driver = HeadlessDriver::default();
    let controller = mock();
    controller.set_permission(PermissionStatus::Granted);
    driver.launch(AppDefinition::new().with_module(controller.clone())).unwrap();

    let app = driver.app_mut();
    app.update(|w| {
        w.notify_module(ScheduleNotification(notification("replaced", 1)));
        w.notify_module(ScheduleNotification(notification("replaced", 3)));
        w.notify_module(ScheduleNotification(notification("cancelled", 1)));
        w.notify_module(CancelNotification { id: "cancelled".into() });
        w.notify_module(ScheduleNotification(notification("visible", 0)));
    })
    .unwrap();
    assert!(controller.delivered("visible"));
    driver.advance_to(Duration::from_secs(1)).unwrap();
    assert!(!controller.delivered("cancelled"));
    assert!(!controller.delivered("replaced"));
    driver.advance_to(Duration::from_secs(3)).unwrap();
    assert!(controller.delivered("replaced"));

    driver
        .app_mut()
        .update(|w| {
            w.notify_module(ScheduleNotification(notification("pending", 1)));
            w.notify_module(CancelAllNotifications);
        })
        .unwrap();
    assert!(!controller.delivered("replaced"));
    assert!(!controller.delivered("visible"));
    driver.advance_to(Duration::from_secs(4)).unwrap();
    assert!(!controller.delivered("pending"));
}

#[test]
fn system_url_waits_for_the_first_window() {
    let mut driver = HeadlessDriver::default();
    let controller = mock();
    controller.set_permission(PermissionStatus::Granted);
    driver.launch(AppDefinition::new().with_module(controller.clone())).unwrap();
    driver.app_mut().update(|w| w.notify_module(ScheduleNotification(notification("cold", 0)))).unwrap();
    assert!(controller.tap("cold").unwrap());
    assert!(!driver.advance_to(Duration::ZERO).unwrap().delivered);

    let received = Arc::new(Mutex::new(Vec::new()));
    let routes = received.clone();
    driver
        .app_mut()
        .open_window(WindowOptions::default(), move |cx| {
            let routes = routes.clone();
            cx.on_open_url(move |_, url| {
                routes.lock().unwrap().push(url.as_str().to_owned());
                true
            });
            hstack()
        })
        .unwrap();
    assert_eq!(*received.lock().unwrap(), [PRIVATE_LINK]);
}

#[test]
fn platform_module_reports_unavailable_on_headless() {
    let mut driver = HeadlessDriver::default();
    driver.launch(AppDefinition::new().with_module(module())).unwrap();
    driver
        .app_mut()
        .update(|w| {
            w.call_module(GetNotificationPermission, |_, result| assert_eq!(result, Ok(PermissionStatus::Unavailable)));
            w.call_module(RegisterRemotePush, |_, result| assert_eq!(result, Err(ModuleError::Unavailable)));
        })
        .unwrap();
}

#[test]
fn a_mock_controller_can_be_reused_after_its_app_drops() {
    let controller = mock();
    controller.set_permission(PermissionStatus::Granted);
    {
        let mut driver = HeadlessDriver::default();
        driver.launch(AppDefinition::new().with_module(controller.clone())).unwrap();
        driver.app_mut().update(|w| w.notify_module(ScheduleNotification(notification("old", 0)))).unwrap();
        assert!(controller.delivered("old"));
    }

    let mut driver = HeadlessDriver::default();
    driver.launch(AppDefinition::new().with_module(controller.clone())).unwrap();
    assert!(!controller.delivered("old"));
}
