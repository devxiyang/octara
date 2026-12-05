#![cfg(target_os = "macos")]

#[path = "support/metal.rs"]
mod metal;

use octara::{CaptureSource, HostReply, Input, prelude::*};
use octara_examples::{capture, window_options};
use octara_inspect::HeadlessDriver;

#[test]
fn metal_readback_contains_the_span_background_and_foreground_glyphs() {
    if !metal::available() {
        return;
    }
    let mut driver = HeadlessDriver::default();
    let window = driver
        .app_mut()
        .open_window(window_options("Rich paint", 240.0, 64.0), |_| {
            vstack().padding(8).child(text(
                rich()
                    .text("Before ")
                    .span(
                        "badge",
                        Span {
                            color: Some(rgb(0xff0000).into()),
                            background: Some(rgb(0x00ff00).into()),
                            radius: Some(4.0),
                            padding_x: Some(8.0),
                            ..Default::default()
                        },
                    )
                    .text(" after"),
            ))
        })
        .unwrap();
    let mut capture = capture::provider();
    let mut viewport = driver.app().runtime().window(window).unwrap().options().viewport.clone();
    for scale in [1.0, 2.0] {
        viewport.scale = scale;
        driver.dispatch(window, Input::Host(HostReply::ViewportChanged(viewport.clone()))).unwrap();
        let pixels = capture.capture_window(driver.app_mut(), window, CaptureSource::Painted).unwrap().picture;
        let rgba = pixels.rgba().as_chunks::<4>().0;
        assert!(rgba.iter().any(|&[r, g, b, a]| g > 240 && r < 16 && b < 16 && a == 255));
        assert!(rgba.iter().any(|&[r, g, b, a]| r > 200 && g < 72 && b < 16 && a == 255));
    }
}
