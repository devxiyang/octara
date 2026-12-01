//! Regression coverage for retained tab and segment indicators.

#![cfg(not(target_arch = "wasm32"))]

use octara::{NodeId, WindowRuntime, prelude::*};
use octara_inspect::HeadlessDriver;
use octara_kit::{headless::Choice, segmented, tabs};

fn node(window: &WindowRuntime, name: &str) -> NodeId {
    let [node] = window.tree().test_ids(name) else { panic!("expected one node named {name}") };
    *node
}

#[test]
fn tab_and_segment_selection_retarget_the_same_indicator() {
    let mut driver = HeadlessDriver::default();
    let selected = driver.app_mut().build(|build| build.signal(Some("a"))).unwrap();
    let id = driver
        .app_mut()
        .open_window(WindowOptions::default(), move |build| {
            let choices = build.list_from([("a", Choice::new("Short")), ("b", Choice::new("Much longer option"))]);
            col()
                .child(tabs(selected.into(), choices).id("tabs").label("Example tabs"))
                .child(segmented(selected.into(), choices).id("segments").label("Example segments"))
        })
        .unwrap();

    let assert_target = |window: &WindowRuntime, indicator: NodeId, option: &str| {
        let actual = window.geometry(indicator).unwrap().rect;
        let expected = window.geometry(node(window, option)).unwrap().rect;
        assert_eq!(actual, expected, "{option} indicator bounds");
        let motion = window.tree().visual(indicator).motion;
        assert!(matches!(motion.layout, Curve::Spring(_)));
        assert_eq!(motion.flip, FlipMode::Scale);
    };

    let window = driver.app().runtime().window(id).unwrap();
    let tab_indicator = node(window, "tabs-indicator");
    let segment_indicator = node(window, "segments-indicator");
    assert_target(window, tab_indicator, "tabs-tab-a");
    assert_target(window, segment_indicator, "segments-option-a");

    driver.app_mut().update_window(id, |write| write.set(selected, Some("b"))).unwrap();

    let window = driver.app().runtime().window(id).unwrap();
    assert_eq!(node(window, "tabs-indicator"), tab_indicator);
    assert_eq!(node(window, "segments-indicator"), segment_indicator);
    assert_target(window, tab_indicator, "tabs-tab-b");
    assert_target(window, segment_indicator, "segments-option-b");
}
