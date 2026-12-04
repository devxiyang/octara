#![cfg(all(feature = "native", not(target_arch = "wasm32")))]

use octara::prelude::*;
use octara_inspect::HeadlessDriver;
use std::time::Duration;

#[test]
fn an_action_animates_a_derived_style_and_an_instant_reset_interrupts_it() {
    let mut driver = HeadlessDriver::default().with_ram_frames();
    let position = driver.app_mut().build(|build| build.signal(0.0_f32)).unwrap();
    let window = driver
        .app_mut()
        .open_window(WindowOptions::default(), move |build| {
            let offset = build.memo(move |read| 2.0 * read.get(position));
            hstack()
                .size(24)
                .background(Color::BLACK)
                .style_with(move |read, style| style.transform_3d(Transform3D::default().translate(read.get(offset), 0.0, 0.0)))
        })
        .unwrap();
    driver.advance_to(Duration::ZERO).unwrap();
    let x = |driver: &HeadlessDriver| {
        let (frame, _) = driver.ram_frame(window).unwrap();
        let black = octara_render::frame::pack_color(Color::BLACK);
        let draw = frame.streams.draws.iter().find(|draw| draw.color == black).expect("authored rectangle");
        frame.streams.transforms[draw.transform_id as usize].m[4]
    };
    assert_eq!(x(&driver), 0.0);

    driver
        .app_mut()
        .update_window(window, |write| {
            with_animation(Animation::linear(0.2), || write.set(position, 20.0));
        })
        .unwrap();
    driver.advance_to(Duration::ZERO).unwrap();
    assert_eq!(x(&driver), 0.0);
    driver.advance_to(Duration::from_millis(100)).unwrap();
    assert!((x(&driver) - 20.0).abs() < 0.001);

    driver
        .app_mut()
        .update_window(window, |write| {
            without_animation(|| write.set(position, 30.0));
        })
        .unwrap();
    driver.advance_to(Duration::from_millis(100)).unwrap();
    assert_eq!(x(&driver), 60.0);
}
