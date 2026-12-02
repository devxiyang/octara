#![cfg(target_os = "macos")]

#[path = "support/metal.rs"]
mod metal;

use octara::model::input::WheelStage;
use octara::prelude::*;
use octara::{CaptureSource, Input, InteractionEvent, WheelPhase};
use octara_examples::{capture, window_options};
use octara_inspect::{AgentCommand, AgentRequest, HeadlessDriver, driver::PaintedCapture};

#[test]
fn metal_readback_tracks_scroll_positions_at_retina_scales() {
    if !metal::available() {
        return;
    }
    for scale in [2.0, 3.0] {
        let mut driver = HeadlessDriver::default().with_capture(PaintedCapture::new(|scene, width, height, scale, sample| {
            octara_gpu::capture(scene, width, height, scale, sample).map_err(|error| error.to_string())
        }));
        let mut options = window_options("Scrolling rows", 168.0, 112.0);
        options.viewport.scale = scale;
        let window = driver
            .app_mut()
            .open_window(options, |_| {
                col()
                    .w(160)
                    .h(100)
                    .test_id("port")
                    .overflow_y(Overflow::Scroll)
                    .children((0..160).map(|row| el().w(160).h(18).shrink(0.0).bg(rgb(if row % 2 == 0 { 0xff0000 } else { 0x00ff00 }))))
            })
            .unwrap();
        let sample = |driver: &mut HeadlessDriver| {
            let receipt =
                driver.execute(AgentRequest::new(Some(window), AgentCommand::Capture { source: CaptureSource::Painted, settle_ms: 0 }));
            assert!(receipt.ok, "{receipt:?}");
            let captured = receipt.capture.unwrap();
            assert_eq!(captured.sample.sampled_at, driver.app().runtime().now());
            assert_eq!(Some(captured.sample.revision), receipt.progress.committed_frame);
            let picture = captured.picture;
            assert_eq!((picture.width(), picture.height()), ((168.0 * scale) as u32, (112.0 * scale) as u32));
            picture.pixel((30.0 * scale) as u32, (25.0 * scale) as u32).unwrap()
        };
        assert_eq!(sample(&mut driver), [0, 255, 0, 255]);
        let wheel = InteractionEvent::Wheel {
            pos: Point::new(30.0, 25.0),
            delta: Vec2::new(0.0, 18.0),
            phase: WheelPhase::Direct(WheelStage::Move),
            mods: Modifiers::empty(),
        };
        assert!(driver.dispatch(window, Input::Interaction(wheel)).unwrap().handled);
        let runtime = driver.app().runtime().window(window).unwrap();
        assert_eq!(runtime.tree().scroll(runtime.tree().test_ids("port")[0]).unwrap().offset.y, 18.0);
        assert_eq!(sample(&mut driver), [255, 0, 0, 255]);
    }
}

#[test]
fn auto_scrollbar_readback_holds_on_hover_and_fades_on_the_gpu_clock() {
    if !metal::available() {
        return;
    }
    use std::time::Duration;

    let mut driver = HeadlessDriver::default();
    let window = driver
        .app_mut()
        .open_window(window_options("Automatic scrollbar", 100.0, 80.0), |_| {
            col()
                .w(100)
                .h(80)
                .bg(rgb(0xffffff))
                .scroll_policy(ScrollPolicy { axes: ScrollAxes::Y, smooth_wheel: false, ..Default::default() })
                .child(el().h(400).shrink(0.0))
        })
        .unwrap();
    let publication = driver.publication(window).unwrap();
    let contrast = |driver: &HeadlessDriver, y| {
        let picture = capture::window(&publication, 1.0, driver.app().runtime().now()).unwrap();
        let [r, g, b, _] = picture.pixel(95, y).unwrap();
        765 - (u16::from(r) + u16::from(g) + u16::from(b))
    };
    assert_eq!(contrast(&driver, 12), 0);
    driver
        .dispatch(
            window,
            Input::Interaction(InteractionEvent::PointerMove {
                id: octara::PointerId(1),
                pos: Point::new(95.0, 30.0),
                mods: Modifiers::empty(),
            }),
        )
        .unwrap();
    let hovered = contrast(&driver, 12);
    assert!(hovered > 0);
    driver.advance_to(Duration::from_secs(2)).unwrap();
    assert_eq!(contrast(&driver, 12), hovered);

    driver.dispatch(window, Input::Interaction(InteractionEvent::PointerLeave)).unwrap();
    driver
        .dispatch(
            window,
            Input::Interaction(InteractionEvent::Wheel {
                pos: Point::new(50.0, 25.0),
                delta: Vec2::new(0.0, 40.0),
                phase: WheelPhase::Discrete,
                mods: Modifiers::empty(),
            }),
        )
        .unwrap();
    let active = contrast(&driver, 18);
    driver.advance_to(Duration::from_millis(2800)).unwrap();
    let fading = contrast(&driver, 18);
    assert!(0 < fading && fading < active && active < hovered, "hovered={hovered}, active={active}, fading={fading}");
    driver.advance_to(Duration::from_secs(3)).unwrap();
    assert_eq!(contrast(&driver, 18), 0);
}
