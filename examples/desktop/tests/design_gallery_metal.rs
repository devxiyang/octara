#![cfg(target_os = "macos")]

#[path = "support/metal.rs"]
mod metal;

use octara::{CaptureSource, prelude::*};
use octara_examples::{capture, design_gallery, window_options};
use octara_inspect::HeadlessDriver;
use std::time::Duration;

#[test]
fn gallery_readback_distinguishes_theme_density_and_page() {
    if !metal::available() {
        return;
    }
    let (width, height) = design_gallery::SIZE;
    let mut capture = capture::provider();
    let mut picture = |options| {
        let mut driver = HeadlessDriver::direct(Default::default());
        let id = driver
            .app_mut()
            .open_window(window_options(design_gallery::TITLE, width, height), move |build| design_gallery::view_with(build, options))
            .unwrap();
        driver.advance_to(Duration::from_millis(500)).unwrap();
        let pixels = capture.capture_window(driver.app_mut(), id, CaptureSource::Painted).unwrap().picture;
        assert_eq!((pixels.width(), pixels.height()), (width as u32, height as u32));
        let background = pixels.pixel(0, 0).unwrap();
        assert_eq!(background[3], 255);
        assert!(pixels.rgba().as_chunks::<4>().0.iter().any(|&pixel| pixel != background));
        pixels
    };

    for theme in design_gallery::GalleryTheme::ALL {
        let options = design_gallery::GalleryOptions { theme, ..Default::default() };
        let compact = picture(design_gallery::GalleryOptions { density: Density::Compact, ..options });
        let comfortable = picture(design_gallery::GalleryOptions { density: Density::Comfortable, ..options });
        assert_eq!(compact.pixel(0, 0), comfortable.pixel(0, 0));
        assert_ne!(compact, comfortable);
    }

    let light = picture(design_gallery::GalleryOptions::default());
    let dark = picture(design_gallery::GalleryOptions { theme: design_gallery::GalleryTheme::Dark, ..Default::default() });
    assert_ne!(light.pixel(0, 0), dark.pixel(0, 0));
    let inputs = picture(design_gallery::GalleryOptions { page: design_gallery::GalleryPage::Inputs, ..Default::default() });
    assert_ne!(light, inputs);
}
