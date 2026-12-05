#![cfg(target_os = "macos")]

#[path = "support/metal.rs"]
mod metal;

use octara::{CaptureSource, Picture, prelude::*};
use octara_examples::{
    capture,
    storybook::{self, Appearance, Story, StorybookOptions},
};
use octara_inspect::HeadlessDriver;
use std::time::Duration;

#[test]
fn metal_readback_distinguishes_palettes_stories_and_density() {
    if !metal::available() {
        return;
    }
    let mut capture = capture::provider();
    let mut picture = |options| -> (Picture, Option<Rect>) {
        let mut driver = HeadlessDriver::default();
        let window = driver.app_mut().open_window(storybook::window_options(), move |build| storybook::view_with(build, options)).unwrap();
        driver.advance_to(Duration::from_millis(500)).unwrap();
        let swatch = driver.app().runtime().window(window).unwrap().tree().test_ids("foundations-canvas").first().copied();
        let swatch = swatch.and_then(|node| driver.with_sampled_frame(window, |sample| sample.visual_bounds(node)).unwrap());
        let pixels = capture.capture_window(driver.app_mut(), window, CaptureSource::Painted).unwrap().picture;
        assert_eq!((pixels.width(), pixels.height()), (1440, 1000));
        assert_eq!(pixels.pixel(0, 0).unwrap()[3], 255);
        (pixels, swatch)
    };
    let mut pages = Vec::new();
    for (_, options) in storybook::capture_cases() {
        let (pixels, swatch) = picture(options);
        if options.story == Story::Foundations {
            let bounds = swatch.unwrap();
            let (x, y) = ((bounds.x + bounds.w * 0.5) as u32, (bounds.y + bounds.h * 0.5) as u32);
            let pixel = pixels.pixel(x, y).unwrap();
            match options.appearance {
                Appearance::Light => assert!(pixel[..3].iter().all(|&value| value > 247), "{pixel:?}"),
                Appearance::Dark => assert!(pixel[..3].iter().all(|&value| value < 40), "{pixel:?}"),
                _ => unreachable!(),
            }
        }
        pages.push(pixels);
    }
    for (index, page) in pages.iter().enumerate() {
        for other in &pages[..index] {
            let changed = page.rgba().as_chunks::<4>().0.iter().zip(other.rgba().as_chunks::<4>().0).filter(|(a, b)| a != b).count();
            assert!(changed > 2_000, "the two previews differ by only {changed} pixels");
        }
    }
    let (compact, _) =
        picture(StorybookOptions { appearance: Appearance::Light, density: Density::Compact, story: Story::Actions, ..Default::default() });
    assert_ne!(pages[1], compact);
}
