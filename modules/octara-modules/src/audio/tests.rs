#![cfg(not(target_arch = "wasm32"))]

use std::time::Duration;

use octara::AppDefinition;
use octara::module::ModuleObservationKind;
use octara_inspect::HeadlessDriver;

use super::*;

#[test]
fn mock_records_pcm_and_updates_the_meter() {
    let microphone = mock();
    let control = microphone.control();
    let mut driver = HeadlessDriver::default();
    driver.launch(AppDefinition::new().with_module(microphone)).unwrap();
    let (status, session) =
        driver.app_mut().build(|build| (build.env_key::<crate::audio::AudioHandleKey>().unwrap().status(), build.signal(None))).unwrap();
    driver
        .app_mut()
        .update(|write| {
            write.call_module(ListDevices, |_, result| assert_eq!(result.unwrap().len(), 2));
            write.call_module(StartRecording { device: Some("mock-input".into()) }, move |write, result| {
                write.set(session, Some(result.unwrap()));
            });
            write.call_module(StartRecording::default(), |_, result| assert_eq!(result, Err(ModuleError::Busy)));
        })
        .unwrap();

    let id = driver.app_mut().update(|write| write.get(session).unwrap()).unwrap();
    let pcm = AudioPcm::new(48_000, 1, [0.5, -0.5]).unwrap();
    control.record(id, &pcm).unwrap();
    driver.advance_to(Duration::from_millis(20)).unwrap();
    driver
        .app_mut()
        .update(|write| {
            assert_eq!(
                write.get(status),
                AudioStatus {
                    state: SessionState::Running { id, kind: SessionKind::Recording },
                    level: AudioLevel { peak: 0.5, rms: 0.5 },
                }
            );
            let pcm = pcm.clone();
            write.call_module(Stop(id), move |_, result| assert_eq!(result, Ok(Some(pcm))));
        })
        .unwrap();
    assert_eq!(control.record(id, &pcm), Err(ModuleError::Cancelled));
}

#[test]
fn mock_playback_finishes_and_redacts_calls() {
    let playback = mock();
    let control = playback.control();
    let mut driver = HeadlessDriver::default();
    driver.launch(AppDefinition::new().with_module(playback)).unwrap();
    let (status, session) =
        driver.app_mut().build(|build| (build.env_key::<crate::audio::AudioHandleKey>().unwrap().status(), build.signal(None))).unwrap();
    let observations = Arc::new(Mutex::new(Vec::new()));
    let captured = observations.clone();
    driver.app_mut().runtime_mut().set_module_observer(Some(Box::new(move |entry| captured.lock().unwrap().push(entry))));

    driver
        .app_mut()
        .update(|write| {
            let pcm = AudioPcm::new(48_000, 2, [1.0, -1.0]).unwrap();
            write.call_module(Play { device: Some("mock-output".into()), pcm }, move |write, result| {
                write.set(session, Some(result.unwrap()));
            });
        })
        .unwrap();
    let id = driver.app_mut().update(|write| write.get(session).unwrap()).unwrap();
    control.finish_playback(id).unwrap();
    driver.advance_to(Duration::from_millis(20)).unwrap();
    driver
        .app_mut()
        .update(|write| {
            assert_eq!(write.get(status), AudioStatus { state: SessionState::Finished(id), level: AudioLevel::default() });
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
fn malformed_pcm_is_rejected_before_backend_start() {
    assert!(AudioPcm::new(0, 1, [0.0]).is_err());
    assert!(AudioPcm::new(48_000, 2, [0.0]).is_err());
    assert!(AudioPcm::new(48_000, 1, [f32::NAN]).is_err());
}
