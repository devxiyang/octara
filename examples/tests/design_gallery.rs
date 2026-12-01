//! Validate all Design Gallery screenshot cases with native layout and CPU painting.

#[path = "support/design_gallery.rs"]
mod fixture;

use octara::{A11yAction, HostReply, Input, prelude::*};
use octara_examples::design_gallery::{GalleryOptions, GalleryPage, GalleryTheme, capture_cases, view};
use octara_examples::{design_gallery, window_options};
use octara_inspect::HeadlessDriver;

#[test]
fn design_gallery_reference_matrix_renders() {
    let pictures: Vec<_> = capture_cases().map(|(name, options)| (name, fixture::reference(options).1)).collect();
    assert_eq!(pictures.len(), 18);
    let picture = |name: &str| &pictures.iter().find(|(stored, _)| stored == name).unwrap().1;
    assert_ne!(picture("gallery-light-default").pixel(0, 0), picture("gallery-dark-default").pixel(0, 0));
    for theme in GalleryTheme::ALL {
        let compact = format!("gallery-{theme}-compact");
        let comfortable = format!("gallery-{theme}-comfortable");
        assert_ne!(picture(&compact).rgba(), picture(&comfortable).rgba(), "{theme} density changes the rendering");
    }
}

#[test]
fn design_gallery_theme_change_retains_control_state() {
    let mut driver = HeadlessDriver::default();
    let (width, height) = design_gallery::SIZE;
    let window = driver.app_mut().open_window(window_options(design_gallery::TITLE, width, height), view).unwrap();
    let node = |driver: &HeadlessDriver, name| driver.app().runtime().window(window).unwrap().tree().test_ids(name)[0];
    let press = |driver: &mut HeadlessDriver, name| {
        let tree = driver.app().runtime().window(window).unwrap().tree();
        let target = tree.guard(node(driver, name));
        assert!(
            driver.dispatch(window, Input::Host(HostReply::AccessibilityAction { target, action: A11yAction::Press })).unwrap().handled
        );
    };
    let loading = node(&driver, "gallery-toggle-loading");
    press(&mut driver, "gallery-toggle-loading");
    press(&mut driver, "gallery-theme-option-dark");
    press(&mut driver, "gallery-density-option-compact");
    let tree = driver.app().runtime().window(window).unwrap().tree();
    let gallery = node(&driver, "gallery");
    assert_eq!(tree.visual(gallery).background, Some(Theme::dark().get(ColorToken::Background)));
    assert_eq!(tree.theme_at(gallery).density(), Density::Compact);
    assert_eq!(node(&driver, "gallery-toggle-loading"), loading);
    let progress = tree.semantics(node(&driver, "gallery-sync-progress")).unwrap().numeric_range.unwrap();
    assert_eq!(progress.value, Some(0.68));
}

#[test]
fn glass_preview_uses_theme_with_portaled_content() {
    let options = GalleryOptions { theme: GalleryTheme::Dark, page: GalleryPage::Overlays, preview_glass: true, ..Default::default() };
    fixture::reference(options);
}
