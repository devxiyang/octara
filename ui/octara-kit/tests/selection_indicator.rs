//! Regression coverage for retained tab and segment indicators.

#![cfg(not(target_arch = "wasm32"))]

use octara::{NodeId, WindowRuntime, prelude::*};
use octara_inspect::HeadlessDriver;
use octara_kit::{Choice, segmented, tabs};

fn node(window: &WindowRuntime, name: &str) -> NodeId {
    let [node] = window.tree().test_ids(name) else { panic!("expected one node named {name}") };
    *node
}

#[test]
fn tabs_and_segments_move_the_indicator_between_selected_controls() {
    let mut driver = HeadlessDriver::default();
    let selected = driver.app_mut().build(|build| build.signal(Some("a"))).unwrap();
    let id = driver
        .app_mut()
        .open_window(WindowOptions::default(), move |build| {
            let choices = build.list_from([("a", Choice::new("Short")), ("b", Choice::new("Much longer option"))]);
            vstack()
                .child(tabs(selected.into(), choices).id("tabs").label("Example tabs"))
                .child(segmented(selected.into(), choices).id("segments").label("Example segments"))
        })
        .unwrap();

    let assert_target = |window: &WindowRuntime, indicator: NodeId, option: &str| {
        let actual = window.geometry(indicator).unwrap().rect;
        let expected = window.geometry(node(window, option)).unwrap().rect;
        assert_eq!((actual.w, actual.h), (expected.w, expected.h), "{option} indicator size");
        assert_eq!(window.tree().physical_parent(indicator), Some(node(window, option)));
        assert!(matches!(window.tree().visual(indicator).layout_animation, Animation::Spring(_)));
        assert!(window.tree().scales_layout_animation(indicator));
    };

    let window = driver.app().runtime().window(id).unwrap();
    let tab_indicator = node(window, "tabs-indicator");
    let segment_indicator = node(window, "segments-indicator");
    assert_target(window, tab_indicator, "tabs-tab-a");
    assert_target(window, segment_indicator, "segments-option-a");

    driver.app_mut().update_window(id, |write| write.set(selected, Some("b"))).unwrap();

    let window = driver.app().runtime().window(id).unwrap();
    let new_tab = node(window, "tabs-indicator");
    let new_segment = node(window, "segments-indicator");
    assert_ne!(new_tab, tab_indicator);
    assert_ne!(new_segment, segment_indicator);
    assert_target(window, new_tab, "tabs-tab-b");
    assert_target(window, new_segment, "segments-option-b");
}
