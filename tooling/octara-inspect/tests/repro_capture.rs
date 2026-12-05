#![cfg(all(debug_assertions, feature = "native", not(target_arch = "wasm32")))]

use octara::prelude::*;
use octara_core::model::semantic::SemanticAction;
use octara_inspect::{AgentAction, AgentCommand, AgentReceipt, AgentRequest, HeadlessDriver, Inspector, conformance, repro::Archive};

const ENTRY: &str = "fixture::startup";

fn startup() -> AppDefinition {
    AppDefinition::new().state_schema("repro/1").window(WindowDefinition::new(WindowOptions::default(), |build| {
        let count = build.persisted("count", || 0u32);
        hstack()
            .test_id("increment")
            .semantic_role(SemanticRole::Button)
            .width(140)
            .height(40)
            .background(ColorToken::Accent)
            .on_tap(move |write| write.update(count, |count| *count += 1))
            .child(text(move |read: &mut ReadCx<'_>| format!("Count {}", read.get(count))).foreground(move |read: &mut ReadCx<'_>| {
                if read.get(count) == 0 { ColorToken::Label } else { ColorToken::custom("repro-unregistered-color") }
            }))
    }))
}

fn send(driver: &mut HeadlessDriver, window: Option<WindowId>, command: AgentCommand) -> AgentReceipt {
    let request = AgentRequest::new(window, command);
    let bytes = driver.exchange(&serde_json::to_vec(&request).unwrap());
    let receipt = serde_json::from_slice(&bytes).unwrap();
    conformance::verify_receipt(&request, &receipt).unwrap();
    receipt
}

#[test]
fn budget_trigger_captures_a_replayable_archive_and_the_exact_action_cycle() {
    let mut driver = HeadlessDriver::default().with_inspector(Inspector::default().with_repro_app(ENTRY));
    let window = driver.launch(startup()).unwrap()[0];
    let started = send(&mut driver, None, AgentCommand::StartRepro { frame_budget_ms: Some(0.000_001), diagnostic: None });
    assert!(started.ok, "{started:?}");
    let pending = send(&mut driver, None, AgentCommand::CaptureRepro { automatic: true });
    assert!(pending.repro.unwrap().decode_archive().unwrap().is_none());
    let initial = send(&mut driver, Some(window), AgentCommand::Observe).snapshot.unwrap();
    let target = initial.nodes.into_iter().find(|node| node.test_id.as_deref() == Some("increment")).unwrap().target;
    let clicked =
        send(&mut driver, Some(window), AgentCommand::Act { target, action: AgentAction::Semantic { action: SemanticAction::Activate } });
    assert!(clicked.cycle.is_some_and(|cycle| cycle.delivered && cycle.handled));
    let captured = send(&mut driver, None, AgentCommand::CaptureRepro { automatic: true }).repro.unwrap();
    assert!(captured.trigger.as_deref().is_some_and(|trigger| trigger.contains("exceeded")));
    let bytes = captured.decode_archive().unwrap().unwrap();
    let archive = Archive::read(bytes.as_slice()).unwrap();
    assert_eq!(archive.cycles.len(), 1);
    assert!(!archive.reference.windows[0].telemetry.as_ref().unwrap().frames.is_empty());
    let first = archive.verify(ENTRY, startup()).unwrap();
    let second = archive.verify(ENTRY, startup()).unwrap();
    assert_eq!(serde_json::to_value(first).unwrap(), serde_json::to_value(second).unwrap());
}

#[test]
fn named_debug_host_is_required_and_repro_requests_are_application_scoped() {
    let mut driver = HeadlessDriver::default();
    let window = driver.launch(startup()).unwrap()[0];
    let start = AgentCommand::StartRepro { frame_budget_ms: None, diagnostic: None };
    let wrong_scope = send(&mut driver, Some(window), start.clone());
    assert_eq!(wrong_scope.code.as_deref(), Some("INSPECT_REQUEST"));
    let no_entry = send(&mut driver, None, start);
    assert_eq!(no_entry.code.as_deref(), Some("INSPECT_REPRO_UNAVAILABLE"));
}

#[test]
fn registered_diagnostic_triggers_capture_before_the_receipt_drains_it() {
    let mut driver = HeadlessDriver::default().with_inspector(Inspector::default().with_repro_app(ENTRY));
    let window = driver.launch(startup()).unwrap()[0];
    let diagnostic = "MISSING_THEME_TOKEN";
    assert!(send(&mut driver, None, AgentCommand::StartRepro { frame_budget_ms: None, diagnostic: Some(diagnostic.into()) }).ok);
    let nodes = send(&mut driver, Some(window), AgentCommand::Observe).snapshot.unwrap().nodes;
    let target = nodes.into_iter().find(|node| node.test_id.as_deref() == Some("increment")).unwrap().target;
    let clicked =
        send(&mut driver, Some(window), AgentCommand::Act { target, action: AgentAction::Semantic { action: SemanticAction::Activate } });
    assert!(clicked.diagnostics.iter().any(|item| item.code.id == diagnostic));
    let captured = send(&mut driver, None, AgentCommand::CaptureRepro { automatic: true }).repro.unwrap();
    assert_eq!(captured.trigger.as_deref(), Some("diagnostic MISSING_THEME_TOKEN"));
    assert!(captured.decode_archive().unwrap().is_some());
}

#[test]
fn direct_frame_reference_pixels_verify_with_the_injected_provider() {
    use octara_core::model::capture::Picture;
    use octara_inspect::driver::PaintedCapture;

    let provider = || {
        PaintedCapture::new(|view, _| {
            let [width, height] = view.header.viewport_px.map(|value| value.ceil().max(1.0) as u32);
            let color = view.streams.draws.last().map_or([0; 4], |item| {
                octara_render::frame::unpack_half4(item.color).map(|value| (value.clamp(0.0, 1.0) * 255.0).round() as u8)
            });
            Ok(Picture::new(width, height, color.repeat((width * height) as usize)).unwrap())
        })
    };
    let mut driver = HeadlessDriver::default().with_inspector(Inspector::default().with_repro_app(ENTRY)).with_capture(provider());
    let window = driver.launch(startup()).unwrap()[0];

    let start = AgentCommand::StartRepro { frame_budget_ms: None, diagnostic: None };
    assert!(send(&mut driver, None, start).ok);
    let initial = send(&mut driver, Some(window), AgentCommand::Observe).snapshot.unwrap();
    let target = initial.nodes.into_iter().find(|node| node.test_id.as_deref() == Some("increment")).unwrap().target;
    assert!(
        send(&mut driver, Some(window), AgentCommand::Act { target, action: AgentAction::Semantic { action: SemanticAction::Activate } })
            .ok
    );

    let recording = send(&mut driver, None, AgentCommand::CaptureRepro { automatic: false }).repro.unwrap();
    let bytes = recording.decode_archive().unwrap().unwrap();
    let archive = Archive::read(bytes.as_slice()).unwrap();
    assert!(archive.reference.windows[0].pixels.is_some());
    assert!(archive.verify_with_capture(ENTRY, startup(), provider()).is_ok());
}
