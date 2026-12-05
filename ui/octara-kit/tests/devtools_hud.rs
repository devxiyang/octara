#![cfg(all(unix, feature = "devtools"))]
#![cfg(all(debug_assertions, unix))]

use octara::{Input, InteractionEvent, PointerId, prelude::*};
use octara_inspect::{
    AgentAction, AgentCommand, AgentRequest, HeadlessDriver, Inspector, TargetRef,
    protocol::{TreeSnapshot, WindowRef},
    repro::Archive,
    transport::unix::UnixTransport,
};
use octara_kit::devtools::DevtoolsExt;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    thread,
    time::{Duration, Instant},
};

#[test]
fn hud_and_companion_use_the_same_inspector_without_resizing_the_window() {
    let folder = tempfile::tempdir().unwrap();
    let socket = folder.path().join("inspect.sock");
    let mut transport = UnixTransport::bind(&socket).unwrap();
    let mut driver = HeadlessDriver::default().with_inspector(Inspector::default().with_repro_app("fixture::startup"));
    let definition = AppDefinition::new()
        .window(WindowDefinition::new(WindowOptions::default(), |_| {
            vstack().test_id("app-content").fill_width().fill_height().track_interaction().child("Application")
        }))
        .with_devtools(socket);
    let target = driver.launch(definition).unwrap()[0];
    let before = observe(&mut driver, target);
    let initial = before.nodes.iter().find(|node| node.test_id.as_deref() == Some("app-content")).unwrap().geometry;
    assert!(find(&before, "octara-devtools-hud").is_none());

    toggle(&mut driver, target);
    let mut clock = Duration::ZERO;
    wait_for_socket(&mut driver, &mut transport, &mut clock, target, None);
    let docked = observe(&mut driver, target);
    assert!(find(&docked, "octara-devtools-hud").is_some());
    assert!(find(&docked, "octara-devtools-capture-repro").is_some());
    assert_eq!(docked.viewport, before.viewport);
    assert_eq!(docked.nodes.iter().find(|node| node.test_id.as_deref() == Some("app-content")).unwrap().geometry, initial);

    press(&mut driver, target, find(&docked, "octara-devtools-switch").unwrap());
    let companion = driver.app().runtime().windows().map(|(&id, _)| id).find(|&id| id != target).unwrap();
    assert!(find(&observe(&mut driver, target), "octara-devtools-hud").is_none());
    let hover = Input::Interaction(InteractionEvent::PointerMove { id: PointerId(0), pos: point(48.0, 160.0), mods: Modifiers::empty() });
    driver.dispatch(target, hover).unwrap();
    wait_for_socket(&mut driver, &mut transport, &mut clock, target, Some(companion));
    let detached = observe(&mut driver, companion);
    assert!(find(&detached, "octara-devtools-companion").is_some());
    assert!(find(&detached, "octara-devtools-capture-repro").is_some());
    let app = observe(&mut driver, target);
    assert!(find(&app, "octara-devtools-visualization").is_some());
    assert_eq!(app.viewport, before.viewport);
    assert_eq!(app.nodes.iter().find(|node| node.test_id.as_deref() == Some("app-content")).unwrap().geometry, initial);

    press(&mut driver, companion, find(&detached, "octara-devtools-frames").unwrap());
    let frames = observe(&mut driver, companion);
    assert!(frames.nodes.iter().any(|node| node.text.as_deref().is_some_and(|text| text.starts_with("120 Hz frame budget"))));

    press(&mut driver, companion, find(&frames, "octara-devtools-signals").unwrap());
    let signals = observe(&mut driver, companion);
    assert!(signals.nodes.iter().any(|node| node.text.as_deref().is_some_and(|text| text.contains("dependencies"))));

    press(&mut driver, companion, find(&signals, "octara-devtools-switch").unwrap());
    assert!(driver.app().window(companion).is_none());
    assert!(find(&observe(&mut driver, target), "octara-devtools-hud").is_some());

    toggle(&mut driver, target);
    assert!(find(&observe(&mut driver, target), "octara-devtools-hud").is_none());
}

#[test]
fn capture_repro_saves_the_inspector_archive() {
    let folder = tempfile::tempdir().unwrap();
    let socket = folder.path().join("inspect.sock");
    let mut transport = UnixTransport::bind(&socket).unwrap();
    let mut driver = HeadlessDriver::default().with_inspector(Inspector::default().with_repro_app("fixture::startup"));
    let definition = AppDefinition::new()
        .window(WindowDefinition::new(WindowOptions::default(), |_| {
            vstack().fill_width().fill_height().track_interaction().child("Application")
        }))
        .with_devtools_output_dir(socket, folder.path());
    let target = driver.launch(definition).unwrap()[0];
    toggle(&mut driver, target);

    let mut clock = Duration::ZERO;
    let mut started = false;
    let mut pressed = false;
    let mut archive = None;
    drive_until(&mut driver, &mut transport, &mut clock, |driver, transport| {
        transport
            .pump(&mut |request: AgentRequest| {
                let receipt = driver.execute(request.clone());
                match request.command {
                    AgentCommand::StartRepro { frame_budget_ms: None, diagnostic: None } => {
                        assert_eq!(request.window, None);
                        assert!(receipt.ok, "{:?}", receipt.message);
                        assert!(receipt.repro.is_some());
                        started = true;
                    }
                    AgentCommand::CaptureRepro { automatic: false } => {
                        assert_eq!(request.window, None);
                        assert!(receipt.ok, "{:?}", receipt.message);
                        let repro = receipt.repro.as_ref().unwrap();
                        assert!(repro.events > 0);
                        archive = repro.decode_archive().unwrap();
                    }
                    AgentCommand::InspectDevtools => {}
                    other => panic!("Unexpected HUD request {other:?}"),
                }
                receipt
            })
            .unwrap();

        let tree = observe(driver, target);
        let status = tree.nodes.iter().find(|node| node.test_id.as_deref() == Some("octara-devtools-repro-status"));
        if started && !pressed && status.is_none() {
            let hover =
                Input::Interaction(InteractionEvent::PointerMove { id: PointerId(0), pos: point(48.0, 160.0), mods: Modifiers::empty() });
            driver.dispatch(target, hover).unwrap();
            let tree = observe(driver, target);
            press(driver, target, find(&tree, "octara-devtools-capture-repro").unwrap());
            pressed = true;
        }
        let Some(path) = status.and_then(|node| node.text.as_deref()).and_then(|text| text.strip_prefix("Saved repro to ")) else {
            return false;
        };
        let path = Path::new(path);
        assert_eq!(path.parent().unwrap(), folder.path().canonicalize().unwrap());
        assert_eq!(path.extension().unwrap(), "octara-repro");
        let saved = fs::read(path).unwrap();
        assert_eq!(saved, *archive.as_ref().unwrap());
        assert_eq!(Archive::read(saved.as_slice()).unwrap().app, "fixture::startup");
        assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o600);
        true
    });
}

fn observe(driver: &mut HeadlessDriver, window: WindowId) -> TreeSnapshot {
    driver.execute(AgentRequest::new(Some(window), AgentCommand::Observe)).snapshot.unwrap()
}

fn find(tree: &TreeSnapshot, test_id: &str) -> Option<TargetRef> {
    tree.nodes.iter().find(|node| node.test_id.as_deref() == Some(test_id)).map(|node| node.target)
}

fn toggle(driver: &mut HeadlessDriver, window: WindowId) {
    let primary = if cfg!(target_os = "macos") { Modifiers::META } else { Modifiers::CTRL };
    let event = KeyEvent::new(Key::Char('d'), primary | Modifiers::SHIFT);
    let target = observe(driver, window).target;
    let receipt = driver.execute(AgentRequest::new(Some(window), AgentCommand::Act { target, action: AgentAction::Key { event } }));
    assert_eq!(receipt.handled, Some(true));
}

fn press(driver: &mut HeadlessDriver, window: WindowId, target: TargetRef) {
    let action = AgentAction::Semantic { action: SemanticAction::Activate };
    let receipt = driver.execute(AgentRequest::new(Some(window), AgentCommand::Act { target, action }));
    assert_eq!(receipt.handled, Some(true));
}

fn wait_for_socket(
    driver: &mut HeadlessDriver,
    transport: &mut UnixTransport,
    clock: &mut Duration,
    window: WindowId,
    companion: Option<WindowId>,
) {
    let mut handled = false;
    drive_until(driver, transport, clock, |driver, transport| {
        transport
            .pump(&mut |request: AgentRequest| {
                let receipt = driver.execute(request.clone());
                match request.command {
                    AgentCommand::InspectDevtools => {
                        assert_eq!(request.window, Some(WindowRef::from(window)));
                        assert!(receipt.ok && receipt.devtools.is_some() && receipt.telemetry.is_some());
                        handled = true;
                    }
                    AgentCommand::StartRepro { .. } => assert!(receipt.ok, "{:?}", receipt.message),
                    other => panic!("Unexpected HUD request {other:?}"),
                }
                receipt
            })
            .unwrap();
        handled
            && companion.is_none_or(|companion| {
                observe(driver, companion)
                    .nodes
                    .iter()
                    .any(|node| node.text.as_deref().is_some_and(|text| text.starts_with("app-content ")))
            })
    });
}

fn drive_until(
    driver: &mut HeadlessDriver,
    transport: &mut UnixTransport,
    clock: &mut Duration,
    mut done: impl FnMut(&mut HeadlessDriver, &mut UnixTransport) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        *clock += Duration::from_millis(10);
        driver.advance_to(*clock).unwrap();
        if done(driver, transport) {
            return;
        }
        assert!(Instant::now() < deadline, "DevTools socket interaction did not complete");
        thread::sleep(Duration::from_millis(5));
    }
}
