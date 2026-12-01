#![cfg(not(target_arch = "wasm32"))]

use octara::{HostReply, Input, InteractionEvent, PointerId, PointerKind, prelude::*};
use octara_inspect::HeadlessDriver;
use octara_kit::{BottomSheetState, DialogState, DrawerSide, DrawerState, dialog, drawer, sheet};
use std::time::Duration;

#[test]
fn themed_slide_overs_follow_window_edges_and_the_sheet_scrim_dismisses() {
    let mut driver = HeadlessDriver::default();
    let (sheet_open, drawer_open) = driver.app_mut().build(|build| (build.signal(true), build.signal(false))).unwrap();
    let viewport = WindowViewport { size: Size::new(400.0, 300.0), scale: 1.0, safe_area: None, keyboard_inset: 60.0 };
    let id = driver
        .app_mut()
        .open_window(WindowOptions { viewport, ..Default::default() }, move |build| {
            col().size(rel(1.0)).child((
                sheet(BottomSheetState::new(build, sheet_open, 160.0))
                    .test_id("sheet")
                    .title("Filters")
                    .height(160.0)
                    .content(|_| text("Filters go here")),
                drawer(DrawerState::new(build, drawer_open, DrawerSide::Right, 160.0))
                    .test_id("drawer")
                    .title("Details")
                    .width(160.0)
                    .content(|_| text("A selected item")),
            ))
        })
        .unwrap();
    {
        let window = driver.app().runtime().window(id).unwrap();
        let [panel] = window.tree().test_ids("sheet") else { panic!("expected one sheet") };
        assert_eq!(window.geometry(*panel).unwrap().rect, Rect::new(0.0, 80.0, 400.0, 160.0));
        assert_eq!(window.tree().semantics(*panel).unwrap().role, Some(Role::Dialog));
        let pos = point(20.0, 30.0);
        let contact = PointerId(1);
        let mods = Modifiers::empty();
        let target = window.hit_test(pos).unwrap();
        let event = InteractionEvent::PointerDown { id: contact, kind: PointerKind::Mouse, target, pos, button: Button::Primary, mods };
        driver.dispatch(id, Input::Interaction(event)).unwrap();
        let target = driver.app().runtime().window(id).unwrap().hit_test(pos);
        driver.dispatch(id, Input::Interaction(InteractionEvent::PointerUp { id: contact, target, pos, mods })).unwrap();
    }
    assert!(!driver.app_mut().update(|write| write.get(sheet_open)).unwrap());
    driver.advance_to(Duration::from_secs(1)).unwrap();
    driver.app_mut().update(|write| write.set(drawer_open, true)).unwrap();
    driver.advance_to(Duration::from_secs(2)).unwrap();
    let window = driver.app().runtime().window(id).unwrap();
    assert!(window.tree().test_ids("sheet").is_empty());
    let [panel] = window.tree().test_ids("drawer") else { panic!("expected one drawer") };
    assert_eq!(window.geometry(*panel).unwrap().rect, Rect::new(240.0, 0.0, 160.0, 240.0));
    driver.app_mut().runtime_mut().set_system_preferences(SystemPreferences { reduced_motion: true, ..Default::default() }).unwrap();
    driver.app_mut().update(|write| write.set(drawer_open, false)).unwrap();
    assert!(driver.app().runtime().window(id).unwrap().tree().test_ids("drawer").is_empty());
}

#[test]
fn adaptive_dialog_keeps_its_panel_on_resize_and_dismisses_with_a_swipe() {
    let mut driver = HeadlessDriver::default();
    let open = driver.app_mut().build(|build| build.signal(true)).unwrap();
    let wide = WindowViewport { size: Size::new(900.0, 600.0), ..Default::default() };
    let id = driver
        .app_mut()
        .open_window(WindowOptions { viewport: wide, ..Default::default() }, move |_| {
            col().size(rel(1.0)).child(
                dialog(DialogState::controlled(open.into()))
                    .test_id("adaptive")
                    .title("Filters")
                    .adaptive_sheet(true)
                    .content(|_| col().h(160).child("Filters go here")),
            )
        })
        .unwrap();
    let panel = {
        let window = driver.app().runtime().window(id).unwrap();
        let [panel] = window.tree().test_ids("adaptive") else { panic!("expected one centered dialog") };
        assert!(window.geometry(*panel).unwrap().rect.x > 0.0);
        assert!(window.tree().visual(*panel).translation.is_none());
        *panel
    };

    let compact = WindowViewport { size: Size::new(420.0, 600.0), keyboard_inset: 72.0, ..wide };
    driver.dispatch(id, Input::Host(HostReply::ViewportChanged(compact))).unwrap();
    let (start, end, target) = {
        let window = driver.app().runtime().window(id).unwrap();
        assert_eq!(window.tree().test_ids("adaptive"), &[panel]);
        let rect = window.geometry(panel).unwrap().rect;
        assert_eq!(rect.w, compact.size.width);
        assert_eq!(rect.bottom(), compact.unobscured_size().height);
        let [handle] = window.tree().test_ids("adaptive-handle") else { panic!("expected a sheet handle") };
        let handle = window.geometry(*handle).unwrap().rect;
        let start = point(handle.x + 30.0, handle.y + 12.0);
        let end = point(start.x, start.y + rect.h * 0.60);
        (start, end, window.hit_test(start).expect("the sheet handle can be grabbed"))
    };
    let id_pointer = PointerId(1);
    let mods = Modifiers::empty();
    driver
        .dispatch(
            id,
            Input::Interaction(InteractionEvent::PointerDown {
                id: id_pointer,
                kind: PointerKind::Touch,
                target,
                pos: start,
                button: Button::Primary,
                mods,
            }),
        )
        .unwrap();
    driver.advance_to(Duration::from_millis(120)).unwrap();
    driver.dispatch(id, Input::Interaction(InteractionEvent::PointerMove { id: id_pointer, pos: end, mods })).unwrap();
    let window = driver.app().runtime().window(id).unwrap();
    assert!(window.tree().visual(panel).translation.unwrap().distance.value(0.12) > 0.0);
    let target = window.hit_test(end);
    driver.dispatch(id, Input::Interaction(InteractionEvent::PointerUp { id: id_pointer, target, pos: end, mods })).unwrap();
    assert!(!driver.app_mut().update(|write| write.get(open)).unwrap());
    driver.advance_to(Duration::from_secs(1)).unwrap();
    assert!(driver.app().runtime().window(id).unwrap().tree().test_ids("adaptive").is_empty());
}
