use octara::{
    App,
    prelude::*,
    runtime::{HostCommand, Input},
    tree::editor::EditorSession,
};
use octara_core::model::{
    ask::{ServiceOutcome, ServiceRequest},
    input::{Button, EditorEvent, HostReply, InteractionEvent, Key, KeyEvent, Modifiers, PointerId, PointerKind},
    telemetry::FrameBackend,
    text::TextFragment,
    theme::ColorToken,
};
use octara_inspect::HeadlessDriver;
use octara_pipeline::{DrawRole, NativeEngine, NativeEngineConfig};
use std::time::Duration;
use std::{cell::RefCell, rc::Rc};

fn options() -> WindowOptions {
    WindowOptions {
        viewport: WindowViewport { size: Size::new(260.0, 180.0), scale: 1.0, safe_area: None, keyboard_inset: 0.0 },
        ..Default::default()
    }
}

fn native_app() -> App {
    App::new(|_, _| {
        Box::new(
            NativeEngine::direct(NativeEngineConfig { check_a11y_cache: true, ..Default::default() })
                .with_telemetry_backend(FrameBackend::DstHeadless),
        )
    })
}

fn engine(app: &App, window: WindowId) -> &NativeEngine {
    app.runtime().window(window).unwrap().host_engine::<NativeEngine>().unwrap()
}

fn id(app: &App, window: WindowId, name: &str) -> octara_core::model::identity::NodeId {
    app.runtime().window(window).unwrap().tree().test_ids(name)[0]
}

fn key(app: &mut App, window: WindowId, key: Key, modifiers: Modifiers) {
    let event = InteractionEvent::Key(KeyEvent::new(key, modifiers));
    assert!(app.dispatch(window, Input::Interaction(event)).unwrap().handled);
}

fn down(app: &mut App, window: WindowId, pos: Point, mods: Modifiers) {
    let target = app.runtime().window(window).unwrap().hit_test(pos).expect("pointer target");
    let event = InteractionEvent::PointerDown { id: PointerId(1), kind: PointerKind::Mouse, target, pos, button: Button::Primary, mods };
    assert!(app.dispatch(window, Input::Interaction(event)).unwrap().delivered);
}

fn up(app: &mut App, window: WindowId, pos: Point) {
    let target = app.runtime().window(window).unwrap().hit_test(pos);
    let event = InteractionEvent::PointerUp { id: PointerId(1), target, pos, mods: Modifiers::empty() };
    assert!(app.dispatch(window, Input::Interaction(event)).unwrap().delivered);
}

fn click(app: &mut App, window: WindowId, pos: Point, mods: Modifiers) {
    down(app, window, pos, mods);
    up(app, window, pos);
}

fn selection(app: &App, window: WindowId, node: octara_core::model::identity::NodeId) -> (usize, usize) {
    app.runtime().window(window).unwrap().tree().editor(node).unwrap().selection()
}

#[test]
fn headless_editor_fallback_keeps_unicode_selections_and_clipboard_edits() {
    let mut driver = HeadlessDriver::default();
    let app = driver.app_mut();
    let window = app
        .open_window(options(), |cx| {
            let value = cx.signal("é🚀 word 文".to_owned());
            input().w(220).h(30).value(value).on_input(move |w, text| w.set(value, text.into())).test_id("field")
        })
        .unwrap();
    let field = id(app, window, "field");
    click(app, window, Point::new(2.0, 10.0), Modifiers::empty());
    key(app, window, Key::Right, Modifiers::empty());
    assert_eq!(selection(app, window, field), (2, 2));
    key(app, window, Key::Right, Modifiers::SHIFT);
    assert_eq!(selection(app, window, field), (2, 6));
    key(app, window, Key::Char('c'), Modifiers::META);
    assert!(app.runtime_mut().take_host_commands().iter().any(|command| matches!(
        command,
        HostCommand::Service { request: ServiceRequest::WriteClipboard { items }, .. } if items.as_slice() == [ClipboardItem::Text("🚀".into())]
    )));
    key(app, window, Key::End, Modifiers::empty());
    key(app, window, Key::Left, Modifiers::CTRL);
    assert_eq!(selection(app, window, field), (12, 12));
    key(app, window, Key::Backspace, Modifiers::ALT);
    let value = |app: &App| app.runtime().window(window).unwrap().tree().editor(field).unwrap().value().to_owned();
    assert_eq!(value(app), "é🚀 文");
    key(app, window, Key::Home, Modifiers::empty());
    key(app, window, Key::Delete, Modifiers::empty());
    assert_eq!(value(app), "🚀 文");
    key(app, window, Key::Char('a'), Modifiers::CTRL);
    for outcome in [ServiceOutcome::Error(ServiceError::Denied), ServiceOutcome::ClipboardWritten] {
        key(app, window, Key::Char('x'), Modifiers::CTRL);
        let cut = app.runtime_mut().take_host_commands().into_iter().find_map(|command| match command {
            HostCommand::Service { id, request: ServiceRequest::WriteClipboard { items }, .. } => {
                assert_eq!(items, [ClipboardItem::Text("🚀 文".into())]);
                Some(id)
            }
            _ => None,
        });
        assert_eq!(value(app), "🚀 文");
        app.dispatch(window, Input::Host(HostReply::ServiceReply { id: cut.unwrap(), outcome })).unwrap();
    }
    assert_eq!(value(app), "");
    key(app, window, Key::Char('v'), Modifiers::CTRL);
    let paste = app.runtime_mut().take_host_commands().into_iter().find_map(|command| match command {
        HostCommand::Service { id, request: ServiceRequest::ReadClipboard { accept }, .. } if accept == ClipboardKinds::TEXT => Some(id),
        _ => None,
    });
    app.dispatch(
        window,
        Input::Host(HostReply::ServiceReply {
            id: paste.unwrap(),
            outcome: ServiceOutcome::Clipboard(vec![ClipboardItem::Text("中\r\n文".into())]),
        }),
    )
    .unwrap();
    assert_eq!(value(app), "中文");
    assert_eq!(selection(app, window, field), (6, 6));
}

#[test]
fn paste_bubbles_through_the_portal_owner_before_editor_insertion() {
    let mut driver = HeadlessDriver::default();
    let app = driver.app_mut();
    let calls = Rc::new(RefCell::new(Vec::new()));
    let window = app
        .open_window(options(), {
            let calls = calls.clone();
            move |cx| {
                let value = cx.signal(String::new());
                let owner_calls = calls.clone();
                let field_calls = calls.clone();
                col()
                    .on_paste(move |_, event| {
                        calls.borrow_mut().push("root");
                        event.items.iter().any(|item| matches!(item, ClipboardItem::Files(_)))
                    })
                    .child(
                        el().test_id("portal-owner")
                            .on_paste(move |_, event| {
                                owner_calls.borrow_mut().push("portal owner");
                                event.items.iter().any(|item| matches!(item, ClipboardItem::Image { .. }))
                            })
                            .portal(
                                |_| true,
                                move |_| {
                                    let field_calls = field_calls.clone();
                                    input().value(value).on_input(move |w, text| w.set(value, text.to_owned())).test_id("field").on_paste(
                                        move |_, _| {
                                            field_calls.borrow_mut().push("editor");
                                            false
                                        },
                                    )
                                },
                            ),
                    )
                    .child(el().focusable().test_id("other"))
            }
        })
        .unwrap();
    let field = id(app, window, "field");
    let focus = |app: &mut App, node| {
        let target = app.runtime().window(window).unwrap().tree().guard(node);
        app.dispatch(window, Input::Host(HostReply::FocusChanged { target: Some(target), visible: true })).unwrap();
    };
    let paste = |items| Input::Host(HostReply::Paste(PasteEvent { items }));
    let value = |app: &App| app.runtime().window(window).unwrap().tree().editor(field).unwrap().value().to_owned();
    assert!(app.dispatch(window, paste(vec![ClipboardItem::Files(vec!["/tmp/attachment".into()])])).unwrap().handled);
    assert_eq!(&*calls.borrow(), &["root"]);
    calls.borrow_mut().clear();
    focus(app, field);
    assert!(
        app.dispatch(
            window,
            paste(vec![
                ClipboardItem::Image { media_type: "image/png".into(), bytes: vec![1, 2, 3] },
                ClipboardItem::Text("consumed".into()),
            ])
        )
        .unwrap()
        .handled
    );
    assert_eq!(&*calls.borrow(), &["editor", "portal owner"]);
    assert_eq!(value(app), "");

    calls.borrow_mut().clear();
    assert!(app.dispatch(window, paste(vec![ClipboardItem::Text("a\r\nb".into())])).unwrap().handled);
    assert_eq!(&*calls.borrow(), &["editor", "portal owner", "root"]);
    assert_eq!(value(app), "ab");

    calls.borrow_mut().clear();
    key(app, window, Key::Char('v'), Modifiers::CTRL);
    let request = app
        .runtime_mut()
        .take_host_commands()
        .into_iter()
        .find_map(|command| match command {
            HostCommand::Service { id, request: ServiceRequest::ReadClipboard { accept }, .. } if accept == ClipboardKinds::all() => {
                Some(id)
            }
            _ => None,
        })
        .unwrap();
    let other = id(app, window, "other");
    focus(app, other);
    app.dispatch(
        window,
        Input::Host(HostReply::ServiceReply { id: request, outcome: ServiceOutcome::Clipboard(vec![ClipboardItem::Text("stale".into())]) }),
    )
    .unwrap();
    assert!(calls.borrow().is_empty());
    assert_eq!(value(app), "ab");
}

#[test]
fn editor_pointer_uses_settled_composition_and_wrapped_geometry() {
    let mut app = native_app();
    let window = app
        .open_window(options(), |cx| {
            let value = cx.signal("élan two\nline two\n第三行\nlast".to_owned());
            textarea().w(120).rows(2, 2).value(value).on_input(move |w, text| w.set(value, text.into())).test_id("field")
        })
        .unwrap();
    let field = id(&app, window, "field");
    click(&mut app, window, Point::new(1.0, 8.0), Modifiers::empty());
    app.advance_to(Duration::from_secs(1)).unwrap();
    let point = |app: &App, line: usize, fragment: usize| {
        let frame = engine(app, window).latest().unwrap();
        let geometry = frame.editor_geometry.as_ref().unwrap();
        let TextFragment { rect, .. } = geometry.lines[line].fragments[fragment];
        Point::new(geometry.origin.x + rect.x + rect.w * 0.25, geometry.origin.y + rect.y + rect.h * 0.5)
    };
    let first = point(&app, 0, 1);
    click(&mut app, window, first, Modifiers::empty());
    click(&mut app, window, first, Modifiers::empty());
    assert_eq!(selection(&app, window, field), (0, 5));

    down(&mut app, window, first, Modifiers::empty());
    assert_eq!(selection(&app, window, field), (0, 9));
    let second = point(&app, 1, 1);
    up(&mut app, window, second);
    assert_eq!(selection(&app, window, field), (0, 18));
    key(&mut app, window, Key::Down, Modifiers::SHIFT);
    assert_eq!(selection(&app, window, field), (0, 28));
    assert!(engine(&app, window).latest().unwrap().editor_geometry.as_ref().unwrap().origin.y < 0.0);
    let third = point(&app, 2, 0);
    app.advance_to(Duration::from_secs(2)).unwrap();
    click(&mut app, window, third, Modifiers::empty());
    assert_eq!(selection(&app, window, field), (19, 19));

    let session = EditorSession::active(app.runtime().window(window).unwrap().tree()).unwrap();
    let composing = EditorEvent::Edit {
        session: session.id(),
        expected_rev: session.editor().document_rev(),
        edit: octara::TextEdit::Mark {
            text: "あ".into(),
            selection: Some(std::ops::Range { start: 3, end: 3 }),
            replacement: None,
            clauses: Default::default(),
        },
    };
    app.dispatch(window, Input::Editor(composing)).unwrap();
    let third = point(&app, 2, 1);
    app.advance_to(Duration::from_secs(3)).unwrap();
    click(&mut app, window, third, Modifiers::empty());
    let editor = app.runtime().window(window).unwrap().tree().editor(field).unwrap();
    assert!(editor.composition().is_none());
    assert_eq!(editor.value(), "élan two\nline two\nあ第三行\nlast");
    assert_eq!(editor.selection(), (22, 22));
}

#[test]
fn double_click_drag_uses_words_and_single_click_uses_horizontal_scroll() {
    let mut app = native_app();
    let content = "élan two followed by a long horizontal run 尾字";
    let window = app
        .open_window(options(), |cx| {
            let value = cx.signal(content.to_owned());
            let empty = cx.signal(String::new());
            col()
                .child(input().w(95).h(30).value(value).test_id("field"))
                .child(input().w(95).h(30).secure(true).value(value).test_id("secure"))
                .child(input().w(95).h(30).placeholder("Placeholder").value(empty).test_id("empty"))
        })
        .unwrap();
    let [field, secure, empty] = ["field", "secure", "empty"].map(|name| id(&app, window, name));
    let point = |app: &App, byte| {
        let frame = engine(app, window).latest().unwrap();
        let geometry = frame.editor_geometry.as_ref().unwrap();
        let fragment = geometry.lines[0].fragments.iter().find(|fragment| fragment.range.start == byte).unwrap();
        let rect = fragment.rect;
        Point::new(geometry.origin.x + rect.x + rect.w * 0.25, geometry.origin.y + rect.y + rect.h * 0.5)
    };
    click(&mut app, window, Point::new(2.0, 10.0), Modifiers::empty());
    app.advance_to(Duration::from_secs(1)).unwrap();
    let first = point(&app, 2);
    let second = point(&app, 6);
    click(&mut app, window, second, Modifiers::empty());
    down(&mut app, window, second, Modifiers::empty());
    assert_eq!(selection(&app, window, field), (6, 9));
    up(&mut app, window, first);
    assert_eq!(selection(&app, window, field), (9, 0));
    key(&mut app, window, Key::End, Modifiers::empty());
    let tail = content.len() - "尾字".len();
    let at = point(&app, tail);
    assert!(engine(&app, window).latest().unwrap().editor_geometry.as_ref().unwrap().origin.x < 0.0);
    assert!(at.x > 0.0 && at.x < 95.0);
    click(&mut app, window, at, Modifiers::empty());
    assert_eq!(selection(&app, window, field), (tail, tail));

    let secure_at = Point::new(4.0, 40.0);
    click(&mut app, window, secure_at, Modifiers::empty());
    click(&mut app, window, secure_at, Modifiers::empty());
    assert_eq!(selection(&app, window, secure), (0, content.len()));
    click(&mut app, window, Point::new(60.0, 70.0), Modifiers::empty());
    assert_eq!(selection(&app, window, empty), (0, 0));
}

#[test]
fn selectable_document_keeps_tree_order_and_pauses_selection_rendering_when_inactive() {
    let mut app = native_app();
    let window = app
        .open_window(options(), |cx| {
            let value = cx.signal("editor".to_owned());
            col()
                .child(
                    col()
                        .selectable(true)
                        .test_id("region")
                        .child(text("first").h(30).test_id("one"))
                        .child(text("second").h(30).test_id("two")),
                )
                .child(input().w(140).h(30).value(value).test_id("input"))
                .child(col().selectable(true).child(text("other").focusable().test_id("other")))
        })
        .unwrap();
    let [region, one, two, editor] = ["region", "one", "two", "input"].map(|name| id(&app, window, name));
    let before = Point::new(2.0, 9.0);
    let after = Point::new(90.0, 39.0);
    down(&mut app, window, after, Modifiers::empty());
    up(&mut app, window, before);
    let selected = |app: &App| app.runtime().window(window).unwrap().tree().doc_selection(region);
    assert_eq!(selected(&app), Some([(two, 6), (one, 0)]));
    click(&mut app, window, Point::new(80.0, 9.0), Modifiers::SHIFT);
    assert_eq!(selected(&app), Some([(two, 6), (one, 5)]));
    key(&mut app, window, Key::Char('a'), Modifiers::CTRL);
    assert_eq!(selected(&app), Some([(one, 0), (two, 6)]));
    let other = id(&app, window, "other");
    let target = app.runtime().window(window).unwrap().tree().guard(other);
    app.dispatch(window, Input::Host(HostReply::FocusChanged { target: Some(target), visible: true })).unwrap();
    key(&mut app, window, Key::Char('c'), Modifiers::META);
    assert!(app.runtime_mut().take_host_commands().iter().any(|command| matches!(
        command,
        HostCommand::Service { request: ServiceRequest::WriteClipboard { items }, .. }
            if items.as_slice() == [ClipboardItem::Text("first\nsecond".into())]
    )));

    let target = app.runtime().window(window).unwrap().tree().guard(editor);
    app.dispatch(window, Input::Host(HostReply::FocusChanged { target: Some(target), visible: true })).unwrap();
    key(&mut app, window, Key::Char('a'), Modifiers::META);
    let tree = app.runtime().window(window).unwrap().tree();
    let normal = tree.theme().get(ColorToken::Selection);
    let dim = ColorToken::TextSubtle.alpha(0.28).resolve(tree.theme()).0;
    let assert_color = |app: &mut App, expected: Color| {
        let expected = expected.to_rgba8().to_u8_array();
        let runtime = app.runtime_mut();
        let now = runtime.now();
        runtime
            .with_host_engine_mut::<NativeEngine, _>(window, |tree, engine| {
                let viewport = engine.latest().unwrap().viewport;
                let sample = engine.sample_capture(tree, viewport, now).unwrap();
                let observed = sample.observe().unwrap();
                for node in [one, two, editor] {
                    let selection = sample.selection(node).expect("the active selection has geometry");
                    assert!(
                        observed.draws_for(node).any(|draw| {
                            if draw.role != DrawRole::Quad || draw.clipped_bounds().intersect(&selection).is_empty() {
                                return false;
                            }
                            let mut rgba = draw.item.color.to_le_bytes();
                            octara_render::pixels::premultiplied_srgb_to_straight(&mut rgba);
                            rgba[3] == expected[3]
                                && rgba[..3].iter().zip(&expected[..3]).all(|(actual, expected)| actual.abs_diff(*expected) <= 3)
                        }),
                        "node {node:?} has no colored selection quad near {selection:?} for {expected:?}",
                    );
                }
            })
            .unwrap();
    };
    assert_color(&mut app, normal);
    assert!(engine(&app, window).latest().unwrap().editor_caret.is_some());
    app.dispatch(window, Input::Interaction(InteractionEvent::WindowActive(false))).unwrap();
    assert_color(&mut app, dim);
    let inactive = engine(&app, window).latest().unwrap();
    assert!(inactive.editor_caret.is_none());
    let inactive_frame = inactive.number;
    app.advance_to(Duration::from_secs(2)).unwrap();
    assert_eq!(engine(&app, window).latest().unwrap().number, inactive_frame);
    app.dispatch(window, Input::Interaction(InteractionEvent::WindowActive(true))).unwrap();
    assert_color(&mut app, normal);
    assert!(engine(&app, window).latest().unwrap().editor_caret.is_some());
}
