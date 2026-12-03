#![cfg(feature = "share")]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use octara::module::{ModuleError, ModuleObservationKind};
use octara::{AppDefinition, WriteCx};
use octara_inspect::replay::{Event, Replay, TraceRecorder};
use octara_inspect::{HeadlessDriver, Inspector};
use octara_modules::share::{ID, PresentShare, ShareFile, ShareOutcome, SharePayload, mock, module};

#[test]
fn mock_records_payloads_and_replay_redacts_calls_and_replies() {
    let recording = Arc::new(Mutex::new(Replay::new([11, 23])));
    let trace = recording.clone();
    let mut driver = HeadlessDriver::with_namespace([11, 23], Default::default())
        .with_inspector(Inspector::default().with_trace_recorder(move |entry| trace.lock().unwrap().record(entry)));
    let share = mock();
    let control = share.handle();
    control.push_outcome(ShareOutcome::Completed);
    driver.launch(AppDefinition::new().with_module(share)).unwrap();
    driver.advance_to(Duration::from_millis(17)).unwrap();

    let payload = SharePayload {
        title: Some("private-share-subject".into()),
        text: Some("private-share-body".into()),
        url: Some("https://example.test/private-share-target".into()),
        files: vec![ShareFile {
            name: "private-share-name".into(),
            media_type: "text/plain".into(),
            bytes: b"private-share-data".to_vec(),
        }],
    };
    driver
        .app_mut()
        .update(|write| {
            write.call_module(PresentShare(payload.clone()), |_, result| assert_eq!(result, Ok(ShareOutcome::Completed)));
            write.call_module(PresentShare(payload.clone()), |_, result| assert_eq!(result, Ok(ShareOutcome::Dismissed)));
        })
        .unwrap();
    assert_eq!(control.take_payloads(), [payload.clone(), payload.clone()]);
    assert!(control.take_payloads().is_empty());

    let recording = recording.lock().unwrap();
    let observations: Vec<_> = recording
        .entries()
        .iter()
        .filter_map(|entry| match &entry.event {
            Event::Module(observation) => Some(observation),
            _ => None,
        })
        .collect();
    let calls = observations.iter().filter(|event| event.kind == ModuleObservationKind::Call).count();
    let replies = observations.iter().filter(|event| event.kind == ModuleObservationKind::Reply).count();
    assert_eq!((calls, replies, observations.len()), (2, 2, 4));
    for event in observations {
        assert_eq!(event.module, ID.0);
        assert_eq!(event.name, "present_share");
        assert_eq!(event.at, Duration::from_millis(17));
        assert_eq!(event.payload.as_ref().and_then(|value| value.as_str()), Some("[REDACTED]"));
    }

    let wire = serde_json::to_string(&*recording).unwrap();
    assert!(!wire.contains("private-share-"));
    assert!(!format!("{:?}", PresentShare(payload)).contains("private-share-"));
}

#[test]
fn invalid_content_does_not_consume_a_mock_outcome() {
    fn invalid(_: &mut WriteCx<'_>, result: Result<ShareOutcome, ModuleError>) {
        assert!(matches!(result, Err(ModuleError::InvalidArgs(_))));
    }

    let mut driver = HeadlessDriver::default();
    let share = mock();
    let control = share.handle();
    control.push_outcome(ShareOutcome::Completed);
    driver.launch(AppDefinition::new().with_module(share)).unwrap();
    driver
        .app_mut()
        .update(|write| {
            write.call_module(PresentShare(SharePayload::default()), invalid);
            write.call_module(PresentShare(SharePayload { url: Some("file:///secret.txt".into()), ..Default::default() }), invalid);
            write.call_module(
                PresentShare(SharePayload {
                    files: vec![ShareFile { name: "../private-share-data".into(), media_type: "text/plain".into(), bytes: vec![0] }],
                    ..Default::default()
                }),
                invalid,
            );
            write.call_module(PresentShare(SharePayload { text: Some("expected".into()), ..Default::default() }), |_, result| {
                assert_eq!(result, Ok(ShareOutcome::Completed));
            });
        })
        .unwrap();
    assert_eq!(control.take_payloads().len(), 1);
}

#[test]
fn platform_module_reports_unavailable_in_the_headless_driver() {
    let mut driver = HeadlessDriver::default();
    driver.launch(AppDefinition::new().with_module(module())).unwrap();
    driver
        .app_mut()
        .update(|write| {
            write.call_module(PresentShare(SharePayload { text: Some("a message".into()), ..Default::default() }), |_, result| {
                assert_eq!(result, Err(ModuleError::Unavailable));
            });
        })
        .unwrap();
}
