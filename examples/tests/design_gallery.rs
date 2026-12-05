//! Validate the Design Gallery's native layout and semantics.

use octara::{HostReply, Input, SemanticAction, prelude::*};
use octara_examples::design_gallery::{GalleryOptions, GalleryPage, GalleryTheme, capture_cases, view};
use octara_examples::{design_gallery, window_options};
use octara_inspect::HeadlessDriver;
use std::time::Duration;

#[test]
fn design_gallery_matrix_lays_out_the_active_page() {
    let cases: Vec<_> = capture_cases().collect();
    assert_eq!(cases.len(), 18);
    for (_, options) in cases {
        with_gallery(options, |window| {
            let tree = window.tree();
            let gallery = tree.test_ids("gallery")[0];
            assert_eq!(tree.theme_at(gallery).density(), options.density);
            assert_eq!(tree.visual(gallery).background, Some(options.theme.theme().get(ColorToken::Canvas)));
            let active = tree.test_ids(&format!("gallery-tabs-panel-{}", options.page))[0];
            assert!(tree.is_shown(active));
            let labels = tree.subtree(active).filter(|&node| tree.is_shown(node) && tree.text(node).is_some()).count();
            assert!(labels >= 8, "the active page has visible labels");
            if options.page == GalleryPage::Inputs {
                let slider = tree.test_ids("gallery-slider")[0];
                assert!(tree.semantics(slider).unwrap().numeric_range.is_some());
                assert!(!window.geometry(slider).unwrap().rect.is_empty());
            }
        });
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
            driver.dispatch(window, Input::Host(HostReply::SemanticAction { target, action: SemanticAction::Activate })).unwrap().handled
        );
    };
    let loading = node(&driver, "gallery-toggle-loading");
    press(&mut driver, "gallery-toggle-loading");
    press(&mut driver, "gallery-theme-option-dark");
    press(&mut driver, "gallery-density-option-compact");
    let tree = driver.app().runtime().window(window).unwrap().tree();
    let gallery = node(&driver, "gallery");
    assert_eq!(tree.visual(gallery).background, Some(Theme::system(octara::ColorScheme::Dark).get(ColorToken::Canvas)));
    assert_eq!(tree.theme_at(gallery).density(), Density::Compact);
    assert_eq!(node(&driver, "gallery-toggle-loading"), loading);
    let progress = tree.semantics(node(&driver, "gallery-sync-progress")).unwrap().numeric_range.unwrap();
    assert_eq!(progress.value, Some(0.68));
}

#[test]
fn glass_preview_uses_theme_with_portaled_content() {
    let options = GalleryOptions { theme: GalleryTheme::Dark, page: GalleryPage::Overlays, preview_glass: true, ..Default::default() };
    with_gallery(options, |window| {
        let tree = window.tree();
        let stage = tree.test_ids("gallery-glass-stage")[0];
        let card = tree.test_ids("gallery-glass-card")[0];
        assert!(tree.visual(stage).radius[0] > 0.0 && tree.visual(stage).radius[0] < tree.visual(card).radius[0]);
        let panel = tree.test_ids("gallery-glass-popover")[0];
        assert!(tree.is_shown(panel));
        assert_eq!(tree.theme_at(panel).get(ColorToken::Canvas), options.theme.theme().get(ColorToken::Canvas));
        assert!(!window.geometry(panel).unwrap().rect.is_empty());
    });
}

fn with_gallery(options: GalleryOptions, inspect: impl FnOnce(&octara::WindowRuntime)) {
    let mut driver = HeadlessDriver::default();
    let (width, height) = design_gallery::SIZE;
    let window = driver
        .app_mut()
        .open_window(window_options(design_gallery::TITLE, width, height), move |build| design_gallery::view_with(build, options))
        .unwrap();
    driver.advance_to(Duration::from_millis(500)).unwrap();
    inspect(driver.app().runtime().window(window).unwrap());
}
