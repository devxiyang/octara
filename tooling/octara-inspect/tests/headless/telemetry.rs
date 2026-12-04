use super::{act, options, target};
use octara::prelude::*;
use octara_core::model::telemetry::{FrameBackend, FrameCapabilities, FrameTelemetrySnapshot};
use octara_inspect::{AgentAction, AgentCommand, AgentReceipt, HeadlessDriver};

fn read(driver: &mut HeadlessDriver, window: WindowId) -> FrameTelemetrySnapshot {
    let request = serde_json::json!({
        "protocol": octara_inspect::protocol::PROTOCOL,
        "window": octara_inspect::protocol::WindowRef::from(window),
        "op": "frame_telemetry",
    });
    let reply = driver.exchange(&serde_json::to_vec(&request).unwrap());
    let receipt: AgentReceipt = serde_json::from_slice(&reply).unwrap();
    assert!(receipt.ok, "{receipt:?}");
    assert!(receipt.progress.presented_frame.is_none());
    receipt.telemetry.unwrap()
}

#[test]
fn headless_frame_history_exposes_real_cycle_and_projection_work() {
    let mut driver = HeadlessDriver::default();
    let window = driver
        .app_mut()
        .open_window(options(), |b| {
            let changed = b.signal(false);
            hstack()
                .width(150)
                .height(36)
                .test_id("change")
                .on_tap(move |w| w.set(changed, true))
                .child(text(move |r: &mut ReadCx<'_>| if r.get(changed) { "A new string shaped by the projection" } else { "Before" }))
        })
        .unwrap();

    assert!(driver.app().runtime().window(window).unwrap().frame_telemetry().is_none());
    assert!(read(&mut driver, window).frames.is_empty());
    let change = target(&driver, window, "change");
    let receipt = act(&mut driver, window, change, AgentAction::Tap { pos: Point::new(10.0, 10.0), modifiers: Default::default() });
    assert!(receipt.ok, "{receipt:?}");
    let history = read(&mut driver, window);
    assert_eq!(history.capabilities, FrameCapabilities::for_backend(FrameBackend::DstHeadless));
    let frame = history.frames.last().unwrap();
    assert_eq!(Some(frame.revision), receipt.progress.committed_frame);
    assert_eq!(frame.observation_rev, Some(receipt.progress.observation_rev));
    assert!(frame.stages.ingress.is_some());
    assert!(frame.stages.react.is_some());
    assert!(frame.stages.commit.is_some());
    assert!(frame.stages.project.is_some());
    assert!(frame.stages.publish.is_some());
    assert!(frame.stages.layout.is_some());
    assert!(frame.stages.text.is_some());
    assert!(frame.stages.paint.is_some());
    assert!(frame.work.layout.unwrap().frames > 0);
    assert!(frame.work.text.unwrap().shapes_built > 0);
    assert!(frame.work.paint.unwrap().drawings_compiled > 0);
    assert!(frame.display_tick.is_none());
    assert!(frame.stamp.is_none());
    assert_eq!(frame.stages.encode, None);
    assert_eq!(frame.stages.gpu, None);
    assert_eq!(frame.stages.present, None);

    driver.app_mut().runtime_mut().invalidate_projection(window).unwrap();
    let settled = driver.app_mut().runtime_mut().settle().unwrap();
    let warm = read(&mut driver, window);
    let repeated = warm.frames.last().unwrap();
    assert!(repeated.revision > frame.revision);
    assert_eq!(repeated.stages.ingress, None);
    assert_eq!(repeated.work.cycle_rounds, Some(settled.rounds));
    assert_eq!(repeated.work.text.unwrap().shapes_built, 0);
    assert_eq!(repeated.work.paint.unwrap().drawings_compiled, 0);

    let idle = super::run(&mut driver, window, AgentCommand::AdvanceClock { ms: 100 });
    assert!(idle.ok);
    assert_eq!(read(&mut driver, window), warm);
}
