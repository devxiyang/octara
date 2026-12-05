//! Fold-aware positioning and retained pane state.

#![cfg(not(target_arch = "wasm32"))]

use octara::prelude::*;
use octara::{HostReply, Input};
use octara_inspect::HeadlessDriver;
use octara_kit::{
    AdaptiveCollapse, DialogState, PopoverState, SplitPaneOptions, SplitPaneState, SplitPaneValue, dialog, popover, split_pane,
};
use octara_pipeline::DrawRole;
use octara_render::frame::abi::CLIP_ROOT;

fn book() -> WindowViewport {
    WindowViewport {
        safe_area: Some(Rect::new(12.0, 24.0, 760.0, 580.0)),
        horizontal_size_class: Some(SizeClass::Regular),
        vertical_size_class: Some(SizeClass::Regular),
        fold: Some(DisplayFold {
            bounds: Rect::new(390.0, 0.0, 20.0, 640.0),
            margins: InsetRect { left: 6.0, right: 6.0, ..Default::default() },
            orientation: Orientation::Vertical,
            state: FoldState::HalfOpened,
        }),
        ..WindowViewport::new(Size::new(800.0, 640.0), 2.0)
    }
}

#[test]
fn fold_and_compact_switch_retain_nodes_scroll_and_draft() {
    let mut driver = HeadlessDriver::default();
    let viewport = book();
    let (split, draft, offset) = driver
        .app_mut()
        .build(|build| {
            (
                SplitPaneState::new(build, SplitPaneValue::new(200.0), SplitPaneOptions::default()),
                build.signal(String::from("original")),
                build.signal(Vec2::default()),
            )
        })
        .unwrap();
    let window = driver
        .app_mut()
        .open_window(WindowOptions { viewport: viewport.clone(), ..Default::default() }, move |_| {
            hstack().fill().child(hstack().width(100).fixed()).child(
                split_pane(split)
                    .id("split")
                    .adaptive_collapse(AdaptiveCollapse::Secondary)
                    .follow_fold_orientation(true)
                    .fill_height()
                    .grow(1.0)
                    .primary(input().fill_width().value(draft).test_id("draft"))
                    .secondary(
                        vstack()
                            .fill()
                            .scroll(Axis::Vertical)
                            .observe_scroll(offset)
                            .test_id("scroll")
                            .child(vstack().height(1600).fixed()),
                    ),
            )
        })
        .unwrap();
    let inspect = |driver: &HeadlessDriver, id: &str| {
        let runtime = driver.app().runtime().window(window).unwrap();
        let node = runtime.tree().test_ids(id)[0];
        (node, runtime.tree().is_shown(node), runtime.geometry(node).map(|layout| layout.rect))
    };
    let (draft_node, _, left) = inspect(&driver, "draft");
    let (scroll_node, _, right) = inspect(&driver, "scroll");
    assert_eq!(left.unwrap().w, 290.0);
    let right_parent = |driver: &HeadlessDriver| {
        let runtime = driver.app().runtime().window(window).unwrap();
        let parent = runtime.tree().physical_parent(scroll_node).unwrap();
        runtime.geometry(parent).unwrap().rect.x
    };
    assert_eq!(right_parent(&driver), 310.0);
    assert_eq!(right.unwrap().w, 390.0);
    driver
        .app_mut()
        .update_window(window, |write| {
            write.set(draft, "keep this draft".into());
            write.scroll_to(scroll_node, Vec2::new(0.0, 100.0));
        })
        .unwrap();
    assert_eq!(driver.app_mut().update_window(window, |write| write.get(offset)).unwrap().y, 100.0);
    let mut compact = viewport.clone();
    compact.size = Size::new(360.0, 700.0);
    compact.safe_area = None;
    compact.horizontal_size_class = Some(SizeClass::Compact);
    compact.fold.as_mut().unwrap().state = FoldState::Closed;
    driver.dispatch(window, Input::Host(HostReply::ViewportChanged(compact))).unwrap();
    assert_eq!(inspect(&driver, "draft").0, draft_node);
    assert!(!inspect(&driver, "draft").1);
    assert!(inspect(&driver, "scroll").1);
    driver.app_mut().update_window(window, |write| split.show_secondary(write, false)).unwrap();
    assert!(inspect(&driver, "draft").1);
    assert_eq!(inspect(&driver, "scroll").0, scroll_node);
    assert!(!inspect(&driver, "scroll").1);
    driver.dispatch(window, Input::Host(HostReply::ViewportChanged(viewport.clone()))).unwrap();
    assert!(inspect(&driver, "draft").1 && inspect(&driver, "scroll").1);
    assert_eq!(right_parent(&driver), 310.0);
    let mut tent = viewport;
    tent.fold =
        Some(DisplayFold { orientation: Orientation::Horizontal, bounds: Rect::new(0.0, 290.0, 800.0, 30.0), ..tent.fold.unwrap() });
    driver.dispatch(window, Input::Host(HostReply::ViewportChanged(tent))).unwrap();
    assert_eq!(inspect(&driver, "draft").0, draft_node);
    assert_eq!(inspect(&driver, "scroll").0, scroll_node);
    let runtime = driver.app().runtime().window(window).unwrap();
    let above = runtime.tree().physical_parent(draft_node).unwrap();
    let below = runtime.tree().physical_parent(scroll_node).unwrap();
    assert_eq!(runtime.geometry(above).unwrap().rect.bottom(), 290.0);
    assert_eq!(runtime.geometry(below).unwrap().rect.y, 320.0);
    driver.app_mut().update_window(window, |write| split.toggle(write, octara_kit::Pane::Primary)).unwrap();
    let runtime = driver.app().runtime().window(window).unwrap();
    assert!(!runtime.tree().is_shown(above));
    assert_eq!(runtime.geometry(below).unwrap().rect.y, 320.0);
    driver
        .app_mut()
        .update_window(window, |write| {
            split.toggle(write, octara_kit::Pane::Primary);
            split.toggle(write, octara_kit::Pane::Secondary);
        })
        .unwrap();
    let runtime = driver.app().runtime().window(window).unwrap();
    assert!(!runtime.tree().is_shown(below));
    assert_eq!(runtime.geometry(above).unwrap().rect.bottom(), 290.0);
    let (draft, offset) = driver.app_mut().update_window(window, |write| (write.get(draft), write.get(offset))).unwrap();
    assert_eq!(draft, "keep this draft");
    assert_eq!(offset.y, 100.0);
}

#[test]
fn popup_and_dialog_stay_inside_their_fold_segments() {
    let mut driver = HeadlessDriver::default();
    let open = driver.app_mut().build(|build| build.signal(false)).unwrap();
    let viewport = book();
    let window = driver
        .app_mut()
        .open_window(WindowOptions { viewport, ..Default::default() }, move |build| {
            let popup = PopoverState::new(build, true);
            hstack()
                .fill()
                .child(hstack().width(520).fixed())
                .child(
                    popover(popup)
                        .test_id("menu")
                        .trigger(hstack().size(40).focusable())
                        .placement(Placement::BELOW.fit(false))
                        .style_panel(|style| style.width(500).max_width(500))
                        .content(|_| "Fold-aware popover"),
                )
                .child(dialog(DialogState::controlled(open.into())).test_id("dialog").title("Fold-aware dialog").content(|_| "Content"))
        })
        .unwrap();
    let bounds = |driver: &HeadlessDriver, name| {
        let runtime = driver.app().runtime().window(window).unwrap();
        let node = runtime.tree().test_ids(name)[0];
        runtime.geometry(node).unwrap().rect
    };
    let popup = bounds(&driver, "menu-popover");
    assert!(popup.x >= 410.0 && popup.right() <= 772.0, "{popup:?}");
    driver.app_mut().update_window(window, |write| write.set(open, true)).unwrap();
    let panel = bounds(&driver, "dialog");
    assert!(panel.x >= 12.0 && panel.right() <= 390.0, "{panel:?}");
}

#[test]
fn keyboard_clipping_a_horizontal_fold_keeps_a_popup_above_the_crease() {
    let mut driver = HeadlessDriver::default();
    let mut viewport = book();
    viewport.keyboard_inset = 320.0;
    viewport.fold =
        Some(DisplayFold { bounds: Rect::new(0.0, 320.0, 800.0, 20.0), orientation: Orientation::Horizontal, ..viewport.fold.unwrap() });
    let window = driver
        .app_mut()
        .open_window(WindowOptions { viewport, ..Default::default() }, |build| {
            let popup = PopoverState::new(build, true);
            vstack().fill().child(vstack().height(300).fixed()).child(
                popover(popup)
                    .test_id("keyboard")
                    .trigger(hstack().size(25))
                    .anchor_target(AnchorTarget::Point(Point::new(520.0, 300.0)))
                    .style_panel(|style| style.height(25))
                    .content(|_| hstack()),
            )
        })
        .unwrap();
    let runtime = driver.app().runtime().window(window).unwrap();
    let node = runtime.tree().test_ids("keyboard-popover")[0];
    let bounds = runtime.geometry(node).unwrap().rect;
    assert!(bounds.h > 0.0 && bounds.bottom() <= 320.0, "{bounds:?}");
    driver
        .with_sampled_frame(window, |sample| {
            let painted = sample.visual_bounds(node).unwrap();
            assert!(painted.h > 0.0 && painted.bottom() <= 320.0, "{painted:?}");
            let frame = sample.observe().unwrap();
            let draws: Vec<_> = frame.draws_for(node).collect();
            assert!(!draws.is_empty());
            assert!(draws.iter().all(|draw| draw.clip_bounds.bottom() <= 320.0));
            let shadow = draws.iter().find(|draw| draw.role == DrawRole::Shadow).unwrap();
            let streams = frame.view().streams;
            let chain = std::iter::successors(Some(shadow.item.clip_chain_id), |&id| {
                (id != CLIP_ROOT).then(|| streams.clip_nodes[id as usize].parent_id)
            });
            assert!(chain.take_while(|&id| id != CLIP_ROOT).any(|id| {
                let node = streams.clip_nodes[id as usize];
                let shape = streams.clip_shapes[node.shape_id as usize];
                let transform = streams.transforms[node.transform_id as usize];
                node.flags == 0 && shape.rect == [12.0, 24.0, 772.0, 320.0] && transform.m == [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
            }));
        })
        .unwrap();
}
