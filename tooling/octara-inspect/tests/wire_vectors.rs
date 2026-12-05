use std::{io::Read, time::Duration};

use octara::{
    App,
    module::{ModuleObservation, ModuleObservationKind},
};
use octara_inspect::{
    AgentCommand, AgentReceipt, AgentRequest, Inspector,
    protocol::events::{EVENT_PROTOCOL, EventBatch},
    replay::{ClockMode, Entry, Event, Replay, TraceRecorder},
    repro::{Archive, Initial, Reference},
};

const HEADER: &[u8] = b"OCTARA-REPRO\x01";

fn fixture_app() -> App {
    App::with_namespace([7, 11], |_, _| panic!("the wire fixture has no windows"))
}

#[test]
fn inspect_v1_request_and_receipt_have_canonical_wire_bytes() {
    let mut inspector = Inspector::default();
    let mut app = fixture_app();
    let request = AgentRequest::new(None, AgentCommand::PollEvents { last_seen_seq: None });
    let mut request_bytes = serde_json::to_vec(&request).unwrap();
    request_bytes.push(b'\n');
    let wire = inspector.exchange(&mut app, &mut (), &request_bytes);
    assert_eq!(request_bytes, include_bytes!("fixtures/inspect-v1-request.jsonl"));
    assert_eq!(wire, include_bytes!("fixtures/inspect-v1-reset.jsonl"));
    let receipt: AgentReceipt = serde_json::from_slice(&wire).unwrap();
    assert_eq!(receipt.protocol, EVENT_PROTOCOL);
    assert_eq!(receipt.events, Some(EventBatch::Reset { current_seq: 0 }));
    assert!(receipt.ok);

    let mut wrong = request;
    wrong.protocol = "octara.inspect/99".into();
    assert_eq!(inspector.execute(&mut app, &mut (), wrong).code.as_deref(), Some("INSPECT_PROTOCOL"));
}

#[test]
fn repro_v1_reads_golden_and_preserves_the_canonical_json_payload() {
    let app = fixture_app();
    let initial = Initial::capture(&app);
    let mut trace = Replay::new(initial.namespace);
    let at = Duration::from_millis(7);
    trace.record(Entry { at, event: Event::Clock { to: at, mode: ClockMode::ManualSettle } });
    trace.record(Entry {
        at,
        event: Event::Module(ModuleObservation {
            at,
            kind: ModuleObservationKind::Reply,
            module: "example.module".into(),
            name: "read".into(),
            ticket: None,
            payload: Some(serde_json::to_value(octara::Redacted::new("private fixture value")).unwrap()),
        }),
    });
    let archive =
        Archive { app: "wire-fixture".into(), initial, trace, cycles: Vec::new(), reference: Reference { at, windows: Vec::new() } };
    let mut written = Vec::new();
    archive.write(&mut written).unwrap();
    let golden = include_bytes!("fixtures/repro-v1.octara-repro");
    assert_eq!(Archive::read(golden.as_slice()).unwrap(), archive);
    assert_eq!(Archive::read(written.as_slice()).unwrap(), archive);
    let golden_json = decompress(golden);
    assert_eq!(decompress(&written), golden_json);
    assert!(golden_json.contains("[REDACTED]"));
    assert!(!golden_json.contains("private fixture value"));

    let mut broken = golden.to_vec();
    broken[HEADER.len() - 1] = 2;
    assert!(Archive::read(broken.as_slice()).is_err());
    assert!(Archive::read(&written[..written.len() - 1]).is_err());
}

fn decompress(bytes: &[u8]) -> String {
    let gzip = bytes.strip_prefix(HEADER).expect("v1 archive header");
    let mut json = String::new();
    flate2::read::MultiGzDecoder::new(gzip).read_to_string(&mut json).unwrap();
    json
}

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
#[test]
fn slow_live_consumer_resynchronizes_from_a_real_window_snapshot() {
    use octara::{WindowId, WindowOptions, hstack};
    use octara_inspect::{HeadlessDriver, InspectHost, protocol::WindowRef};

    struct Host(u64);

    impl InspectHost for Host {
        fn presented_frame(&self, _: WindowId) -> Option<u64> {
            Some(self.0)
        }
    }

    let mut driver = HeadlessDriver::default();
    let id = driver.app_mut().open_window(WindowOptions::default(), |_| hstack()).unwrap();
    let app = driver.app_mut();
    let mut inspector = Inspector::default();
    let mut host = Host(0);
    let snapshot = AgentRequest::new(Some(id), AgentCommand::Observe);
    let cursor = inspector.execute(app, &mut host, snapshot.clone()).event_sequence.unwrap();
    for frame in 1..=65 {
        host.0 = frame;
        inspector.sample_live_events(app, &host);
    }
    let poll = |last_seen_seq| AgentRequest::new(None, AgentCommand::PollEvents { last_seen_seq: Some(last_seen_seq) });
    assert_eq!(inspector.execute(app, &mut host, poll(cursor)).events, Some(EventBatch::Reset { current_seq: cursor + 65 }));
    let snapshot = inspector.execute(app, &mut host, snapshot);
    assert!(snapshot.snapshot.is_some());
    assert_eq!(snapshot.progress.presented_frame, Some(65));
    let resynced = snapshot.event_sequence.unwrap();
    host.0 += 1;
    let Some(EventBatch::Items { current_seq, items }) = inspector.execute(app, &mut host, poll(resynced)).events else {
        panic!("expected a retained event");
    };
    assert_eq!(current_seq, resynced + 1);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].window, WindowRef::from(id));
    assert_eq!(items[0].presented, Some(66));
}

#[test]
fn inspect_v1_items_preserve_window_and_sequence_fields() {
    use octara_inspect::protocol::{WindowRef, events::WindowChange};

    let expected = EventBatch::Items {
        current_seq: 15,
        items: vec![
            WindowChange { seq: 14, window: WindowRef(4_294_967_297), observation: Some(2), presented: Some(7) },
            WindowChange { seq: 15, window: WindowRef(4_294_967_297), observation: None, presented: None },
        ],
    };
    let golden = include_str!("fixtures/inspect-v1-items.json").trim_end();
    assert_eq!(serde_json::from_str::<EventBatch>(golden).unwrap(), expected);
    assert_eq!(serde_json::to_string(&expected).unwrap(), golden);
}

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
#[test]
fn semantic_wire_observes_dispatches_and_redacts() {
    use octara::prelude::*;
    use octara_core::model::semantic::{REDACTED, SEMANTIC_PROTOCOL, SemanticAction, SemanticRole};
    use octara_inspect::{AgentAction, HeadlessDriver, conformance, protocol::WindowRef};

    let mut driver = HeadlessDriver::default();
    let count = driver.app_mut().build(|build| build.signal(0)).unwrap();
    let window = driver
        .app_mut()
        .open_window(WindowOptions::default(), move |_| {
            vstack().child((
                hstack()
                    .semantic_role(SemanticRole::Button)
                    .semantic_key("increment")
                    .semantic_label("Increment")
                    .on_tap(move |write| write.update(count, |count| *count += 1)),
                vstack()
                    .sensitive()
                    .semantic_key("private-key")
                    .semantic_label("private-label")
                    .test_id("private-test")
                    .child(text("private-text").test_id("private-child")),
            ))
        })
        .unwrap();
    let request = AgentRequest::semantic(Some(WindowRef::from(window)), AgentCommand::Observe);
    let response = driver.exchange(&serde_json::to_vec(&request).unwrap());
    let receipt: AgentReceipt = serde_json::from_slice(&response).unwrap();
    conformance::verify_receipt(&request, &receipt).unwrap();
    assert_eq!(receipt.protocol, SEMANTIC_PROTOCOL);
    assert!(receipt.snapshot.is_none());
    let semantic = receipt.semantic.unwrap();
    assert!(semantic.nodes.iter().any(|node| node.sensitive && node.text.as_deref() == Some(REDACTED)));
    let button = semantic.nodes.iter().find(|node| node.key.as_deref() == Some("increment")).unwrap();

    let diagnostics = driver.execute(AgentRequest::new(Some(window), AgentCommand::Observe));
    assert_eq!(diagnostics.semantic, Some(semantic.clone()));
    let serialized = serde_json::to_string(&diagnostics).unwrap();
    for content in ["private-key", "private-label", "private-test", "private-text", "private-child"] {
        assert!(!serialized.contains(content));
    }

    let request = AgentRequest::semantic(
        None,
        AgentCommand::Act { target: button.target, action: AgentAction::Semantic { action: SemanticAction::Activate } },
    );
    let delivered = driver.execute(request.clone());
    conformance::verify_receipt(&request, &delivered).unwrap();
    assert_eq!(delivered.handled, Some(true));
    assert_eq!(driver.app_mut().update(|write| write.get(count)).unwrap(), 1);
}
