//! Rich text, inline attachments, and composition on the native layout engine.

use octara::model::input::{EditorEvent, TextEdit};
use octara::model::text::{ClauseStyle, MarkedClause};
use octara::prelude::*;
use octara::tree::editor::EditorSession;
use octara_examples::window_options;
use octara_inspect::HeadlessDriver;

#[test]
fn span_padding_contributes_to_intrinsic_text_width() {
    let mut driver = HeadlessDriver::default();
    let window = driver
        .app_mut()
        .open_window(window_options("Rich text", 220.0, 72.0), |_| {
            let label = |padding_x| {
                rich()
                    .text("Use ")
                    .span(
                        "label",
                        Span {
                            mono: true,
                            background: Some(rgb(0xd5e8fb).into()),
                            border_color: Some(rgb(0x284572).into()),
                            padding_x: Some(padding_x),
                            ..Default::default()
                        },
                    )
                    .text(" here")
            };
            vstack().align(octara::Align::Start).child((text(label(0.0)).test_id("plain"), text(label(8.0)).test_id("padded")))
        })
        .unwrap();

    let runtime = driver.app().runtime().window(window).unwrap();
    let geometry = |name| runtime.geometry(runtime.tree().test_ids(name)[0]).unwrap().rect;
    assert!((geometry("padded").w - geometry("plain").w - 16.0).abs() < 0.5);
    assert_eq!(geometry("padded").h, geometry("plain").h);
}

#[test]
fn inline_pill_keeps_the_document_text_and_owns_link_hits() {
    const SOURCE: &str = "Use attachment here";
    let mut driver = HeadlessDriver::default();
    let window = driver
        .app_mut()
        .open_window(window_options("Inline attachment", 220.0, 64.0), |_| {
            let range = 4..14;
            let pill = InlinePill {
                icon: Some(NodeIcon::new(&Icon::path(Path::rect(Rect::new(5.0, 5.0, 14.0, 14.0))), None)),
                label: "Wide ffi".into(),
                style: PillStyle {
                    size: 14.0,
                    weight: 600,
                    background: Some(ColorToken::Surface.into()),
                    color: Some(ColorToken::Accent.into()),
                    border_color: Some(rgb(0x284572).into()),
                    radius: 6.0,
                    padding_x: 8.0,
                    padding_y: 4.0,
                    gap: 4.0,
                },
            };
            vstack().padding(logical_pixels(8.0)).child(
                text(rich().text(SOURCE).attachment(pill.attachment(range.clone())).link_range(range, "https://example.test"))
                    .test_id("pill"),
            )
        })
        .unwrap();

    let runtime = driver.app().runtime().window(window).unwrap();
    let label = runtime.tree().test_ids("pill")[0];
    let slot = runtime.tree().text(label).unwrap();
    assert_eq!(&*slot.text, SOURCE);
    let [link] = slot.links.as_slice() else { panic!("one link for the attachment") };
    let bounds = runtime.geometry(label).unwrap().rect;
    let y = bounds.y + bounds.h * 0.5;
    let linked_points = (0..bounds.w.floor() as usize)
        .filter(|&x| runtime.hit_test(Point::new(bounds.x + x as f32, y)).is_some_and(|hit| hit.hit.node() == Some(*link)))
        .count();
    assert!(linked_points >= 24, "the pill reserves hit area for its icon and padding");
}

#[test]
fn marked_clause_styles_preserve_document_and_composition_geometry() {
    let mut driver = HeadlessDriver::default();
    let window = driver
        .app_mut()
        .open_window(window_options("Composition", 180.0, 64.0), |_| input().value("A".to_owned()).width(160).height(40).autofocus())
        .unwrap();
    for styles in [[ClauseStyle::Clause, ClauseStyle::ActiveClause], [ClauseStyle::ActiveClause, ClauseStyle::Clause]] {
        let runtime = driver.app().runtime().window(window).unwrap();
        let active = EditorSession::active(runtime.tree()).unwrap();
        let replacement = active.editor().composition().is_none().then_some(1..1);
        let clauses = [MarkedClause { range: 0..3, style: styles[0] }, MarkedClause { range: 3..9, style: styles[1] }];
        let event = EditorEvent::Edit {
            session: active.id(),
            expected_rev: active.editor().document_rev(),
            edit: TextEdit::Mark { text: "日本語".into(), replacement, selection: None, clauses: clauses.clone().into_iter().collect() },
        };
        assert!(driver.dispatch(window, octara::runtime::Input::Editor(event)).unwrap().handled);
        let runtime = driver.app().runtime().window(window).unwrap();
        let active = EditorSession::active(runtime.tree()).unwrap();
        let editor = active.editor();
        assert_eq!(editor.value(), "A");
        let composition = editor.composition().unwrap();
        assert_eq!(composition.text(), "A日本語");
        assert_eq!(composition.marked(), 1..10);
        assert_eq!(composition.clauses(), clauses);
    }
}
