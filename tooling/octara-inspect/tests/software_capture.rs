#![cfg(all(feature = "native", not(target_arch = "wasm32")))]

use octara::prelude::*;
use octara_inspect::{AgentCommand, AgentRequest, HeadlessDriver};

fn window_options() -> WindowOptions {
    WindowOptions { viewport: WindowViewport { size: Size::new(24.0, 16.0), scale: 1.0, ..Default::default() }, ..Default::default() }
}

#[cfg(not(feature = "software"))]
#[test]
fn default_headless_reports_software_capture_unavailable() {
    let mut driver = HeadlessDriver::default();
    let window = driver.app_mut().open_window(window_options(), |_| hstack().width(8).height(8)).unwrap();
    let receipt = driver.execute(AgentRequest::new(Some(window), AgentCommand::CaptureSoftware { settle_ms: 0 }));
    assert!(!receipt.ok);
    assert_eq!(receipt.code.as_deref(), Some("CAPTURE_UNAVAILABLE"));
    assert!(receipt.software_capture.is_none());
}

#[cfg(feature = "software")]
#[test]
fn software_capture_has_explicit_complete_and_partial_outcomes() {
    use octara_core::model::{backdrop::BackdropFilter, capture::CaptureSource};
    use octara_inspect::{AgentReceipt, conformance::verify_receipt, protocol::SoftwareCaptureOutcome};
    use std::time::Duration;

    let mut driver = HeadlessDriver::default();
    let ordinary = driver.app_mut().open_window(window_options(), |_| hstack().width(10).height(8).background(rgb(0xff0000))).unwrap();
    let partial = driver
        .app_mut()
        .open_window(window_options(), |_| {
            vstack()
                .child(hstack().width(10).height(8).background(rgb(0xff0000)))
                .child(hstack().width(10).height(6).backdrop_filter(BackdropFilter::new(2.0)))
        })
        .unwrap();
    let mut capture = |window, settle_ms| {
        let request = AgentRequest::new(Some(window), AgentCommand::CaptureSoftware { settle_ms });
        let bytes = driver.exchange(&serde_json::to_vec(&request).unwrap());
        let reply: AgentReceipt = serde_json::from_slice(&bytes).unwrap();
        verify_receipt(&request, &reply).unwrap();
        assert!(reply.capture.is_none());
        reply.software_capture.expect("a scoped software capture")
    };

    let first = capture(ordinary, 0);
    assert_eq!(first, capture(ordinary, 0));
    let SoftwareCaptureOutcome::Complete { picture } = first.outcome else { panic!("an ordinary quad should be complete") };
    assert_eq!(picture.pixel(2, 2), Some([255, 0, 0, 255]));

    let partial = capture(partial, 8);
    assert_eq!(partial.sample.sampled_at, Duration::from_millis(8));
    let SoftwareCaptureOutcome::Partial { picture, unsupported } = partial.outcome else {
        panic!("a backdrop must be reported as partial")
    };
    assert_eq!(unsupported, ["backdrop_blur"]);
    assert_eq!(picture.pixel(2, 2), Some([255, 0, 0, 255]));

    let painted = driver.execute(AgentRequest::new(Some(ordinary), AgentCommand::Capture { source: CaptureSource::Painted, settle_ms: 0 }));
    assert_eq!(painted.code.as_deref(), Some("CAPTURE_UNAVAILABLE"));
    assert!(painted.capture.is_none());
}
