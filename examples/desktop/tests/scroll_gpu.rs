#![cfg(target_os = "macos")]

#[path = "support/metal.rs"]
mod metal;

use octara::model::input::WheelStage;
use octara::prelude::*;
use octara::{Input, InteractionEvent, WheelPhase};
use octara_examples::{capture, window_options};
use octara_inspect::HeadlessDriver;

#[test]
fn metal_readback_tracks_scroll_positions_at_retina_scales() {
    if !metal::available() {
        return;
    }
    for scale in [2.0, 3.0] {
        let mut driver = HeadlessDriver::default();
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
        let sample = |driver: &HeadlessDriver| {
            let window = driver.app().runtime().window(window).unwrap();
            let picture = capture::window(window, scale).unwrap();
            assert_eq!((picture.width(), picture.height()), ((168.0 * scale) as u32, (112.0 * scale) as u32));
            picture.pixel((30.0 * scale) as u32, (25.0 * scale) as u32).unwrap()
        };
        assert_eq!(sample(&driver), [0, 255, 0, 255]);
        let wheel = InteractionEvent::Wheel {
            pos: Point::new(30.0, 25.0),
            delta: Vec2::new(0.0, 18.0),
            phase: WheelPhase::Direct(WheelStage::Move),
            mods: Modifiers::empty(),
        };
        assert!(driver.dispatch(window, Input::Interaction(wheel)).unwrap().handled);
        let runtime = driver.app().runtime().window(window).unwrap();
        assert_eq!(runtime.tree().scroll(runtime.tree().test_ids("port")[0]).unwrap().offset.y, 18.0);
        assert_eq!(sample(&driver), [255, 0, 0, 255]);
    }
}
