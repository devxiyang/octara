#![cfg(all(feature = "native", not(target_arch = "wasm32")))]

use octara::{prelude::*, runtime::Input};
use octara_core::model::{
    capture::{CaptureSource, Picture},
    input::HostReply,
};
use octara_inspect::{AgentCommand, AgentRequest, HeadlessDriver, driver::PaintedCapture};
use std::{cell::Cell, rc::Rc, time::Duration};

fn options(width: f32, height: f32, scale: f32) -> WindowOptions {
    WindowOptions { viewport: WindowViewport { size: Size::new(width, height), scale, ..Default::default() }, ..Default::default() }
}

#[test]
fn painted_capture_reuses_the_provider_across_windows_failure_and_resize() {
    let calls = Rc::new(Cell::new(0_u8));
    let call_count = calls.clone();
    let provider = PaintedCapture::new(move |view, _assets| {
        assert!(!view.streams.draws.is_empty());
        let call = call_count.get() + 1;
        call_count.set(call);
        if call == 2 {
            return Err("injected capture failure".into());
        }
        let [width, height] = view.header.viewport_px.map(|extent| extent.ceil() as u32);
        let rgba = [call, 0, 0, 255].repeat((width * height) as usize);
        Ok(Picture::new(width, height, rgba).unwrap())
    });
    let mut driver = HeadlessDriver::default().with_capture(provider);
    let first = driver.app_mut().open_window(options(20.0, 15.0, 1.0), |_| hstack().size(8).background(rgb(0xff0040))).unwrap();
    let second = driver.app_mut().open_window(options(31.0, 11.0, 1.5), |_| hstack().size(8).background(rgb(0xff0040))).unwrap();
    let request = |window, source, settle_ms| AgentRequest::new(Some(window), AgentCommand::Capture { source, settle_ms });

    let first_capture = driver.execute(request(first, CaptureSource::Painted, 0)).capture.unwrap();
    assert_eq!(first_capture.picture.pixel(0, 0), Some([1, 0, 0, 255]));
    assert_eq!((first_capture.picture.width(), first_capture.picture.height()), (20, 15));
    assert_eq!(first_capture.sample.sampled_at, Duration::ZERO);

    let display = driver.execute(request(first, CaptureSource::Display, 0));
    assert_eq!(display.code.as_deref(), Some("CAPTURE_UNAVAILABLE"));
    assert_eq!(calls.get(), 1);

    let failed = driver.execute(request(second, CaptureSource::Painted, 0));
    assert_eq!(failed.code.as_deref(), Some("CAPTURE_UNAVAILABLE"));
    let next = driver.execute(request(second, CaptureSource::Painted, 5)).capture.unwrap();
    assert_eq!(next.picture.pixel(0, 0), Some([3, 0, 0, 255]));
    assert_eq!((next.picture.width(), next.picture.height()), (47, 17));
    assert_eq!(next.sample.sampled_at, Duration::from_millis(5));

    driver.dispatch(first, Input::Host(HostReply::ViewportChanged(options(22.0, 16.0, 2.0).viewport))).unwrap();
    let resized = driver.execute(request(first, CaptureSource::Painted, 3)).capture.unwrap();
    assert_eq!(resized.picture.pixel(0, 0), Some([4, 0, 0, 255]));
    assert_eq!((resized.picture.width(), resized.picture.height()), (44, 32));
    assert_eq!(resized.sample.sampled_at, Duration::from_millis(8));
    assert!(resized.sample.revision > first_capture.sample.revision);

    let reference = driver.repro_reference().unwrap();
    assert_eq!(reference.windows.len(), 2);
    assert!(reference.windows.iter().all(|window| window.pixels.is_some()));
    assert_eq!(calls.get(), 6);
}
