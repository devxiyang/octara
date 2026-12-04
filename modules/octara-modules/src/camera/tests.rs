#![cfg(not(target_arch = "wasm32"))]

use std::time::Duration;

use octara::module::ModuleObservationKind;
use octara::{AppDefinition, Image};
use octara_inspect::HeadlessDriver;

use super::*;

#[test]
fn mock_requests_permission_and_releases_preview_on_background() {
    let camera = mock();
    let control = camera.control();
    let mut driver = HeadlessDriver::default();
    driver.launch(AppDefinition::new().with_module(camera)).unwrap();
    let (status, preview) = driver
        .app_mut()
        .build(|build| {
            let status = build.env_key::<crate::camera::CameraHandleKey>().unwrap().status();
            assert_eq!(build.sample(status).permission, CameraPermission::Status(PermissionStatus::NotDetermined));
            (status, build.signal(None))
        })
        .unwrap();

    driver
        .app_mut()
        .update(|write| {
            write.call_module(StartPreview::default(), |_, result| assert_eq!(result, Err(ModuleError::PermissionDenied)));
            write.call_module(RequestPermission, |_, result| assert_eq!(result, Ok(PermissionStatus::Granted)));
            write.call_module(ListDevices, |_, devices| assert_eq!(devices.unwrap()[0].id, "mock-camera"));
            write.call_module(StartPreview { device: Some("mock-camera".into()) }, move |write, result| {
                write.set(preview, Some(result.unwrap()));
            });
        })
        .unwrap();

    let id = driver.app_mut().update(|write| write.get(preview).unwrap()).unwrap();
    let frame = ImageSource::Pixels(Image::rgba(1, 1, [120, 0, 0, 255]));
    let latest = ImageSource::Pixels(Image::rgba(1, 1, [190, 0, 0, 255]));
    control.frame(id, frame).unwrap();
    control.frame(id, latest.clone()).unwrap();
    driver.advance_to(Duration::from_millis(17)).unwrap();
    driver.app_mut().update(|write| assert_eq!(write.get(status).preview.frame(), Some(&latest))).unwrap();

    driver.dispatch_lifecycle(HostLifecycleEvent::AppBackground).unwrap();
    driver.app_mut().update(|write| assert_eq!(write.get(status).preview, PreviewState::Idle)).unwrap();
    assert_eq!(control.frame(id, latest), Err(ModuleError::Cancelled));
}

#[test]
fn denied_camera_calls_are_redacted() {
    let mut driver = HeadlessDriver::default();
    driver.launch(AppDefinition::new().with_module(MockCamera::new(Vec::new(), PermissionStatus::Denied))).unwrap();
    let observations = Arc::new(Mutex::new(Vec::new()));
    let captured = observations.clone();
    driver.app_mut().runtime_mut().set_module_observer(Some(Box::new(move |entry| captured.lock().unwrap().push(entry))));
    driver
        .app_mut()
        .update(|write| {
            write.call_module(RequestPermission, |_, result| assert_eq!(result, Ok(PermissionStatus::Denied)));
            write.call_module(StartPreview { device: Some("private camera".into()) }, |_, result| assert!(result.is_err()));
        })
        .unwrap();
    let observations = observations.lock().unwrap();
    assert!(observations.iter().any(|entry| entry.kind == ModuleObservationKind::Call));
    assert!(observations.iter().any(|entry| entry.kind == ModuleObservationKind::Reply));
    assert!(
        observations
            .iter()
            .all(|entry| { entry.module == ID.0 && entry.payload.as_ref().and_then(|value| value.as_str()) == Some("[REDACTED]") })
    );
}

#[test]
fn platform_pixels_keep_a_stable_image_and_advance_the_preview_sequence() {
    let feed = Feed::new(PermissionStatus::Granted);
    let id = feed.begin_preview().unwrap();
    feed.rgba(id, 1, 1, [20, 0, 0, 255]).unwrap();
    let PreviewState::Streaming { frame: ImageSource::Pixels(first), sequence: 1, .. } = feed.status().preview else {
        panic!("a frame is available")
    };
    feed.rgba(id, 1, 1, [40, 0, 0, 255]).unwrap();
    let PreviewState::Streaming { frame: ImageSource::Pixels(second), sequence: 2, .. } = feed.status().preview else {
        panic!("the next frame is available")
    };
    assert_eq!(first, second);
    assert_eq!(second.frame().rgba.as_ref(), &[40, 0, 0, 255]);
}
