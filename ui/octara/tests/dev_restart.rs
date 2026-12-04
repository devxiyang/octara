#![cfg(debug_assertions)]

use octara::model::geometry::{LayoutBox, Point, Size, WindowViewport};
use octara::model::input::ContactTarget;
use octara::model::style::State;
use octara::prelude::*;
use octara::tree::editor::EditorSession;
use octara::tree::{NodeId, RuntimeOp, ScrollUpdate, Tree, TreeDelta};
use octara::{CommitOutput, EditorEvent, HostEngine, HostReply, Input, ProjectError, ProjectFeedback, TextEdit};

struct TestHost;

impl HostEngine for TestHost {
    fn project(&mut self, tree: &Tree, _: &TreeDelta, _: WindowViewport, _: f64) -> Result<ProjectFeedback, ProjectError> {
        let updates = tree
            .scroll_nodes()
            .filter_map(|node| {
                let (_, offset) = tree.scroll(node)?.requested?;
                Some(RuntimeOp::UpdateScroll { node, update: ScrollUpdate::Resolve { offset, clamped: false } })
            })
            .collect();
        Ok(ProjectFeedback { updates, ..ProjectFeedback::default() })
    }

    fn commit(&mut self, _: &mut octara::tree::Tree, _: octara::WindowViewport, _: std::time::Duration) -> CommitOutput {
        CommitOutput::default()
    }

    fn rollback(&mut self) {}

    fn hit_test(&self, _: &Tree, _: Point) -> Option<ContactTarget> {
        None
    }

    fn geometry(&self, _: NodeId) -> Option<LayoutBox> {
        None
    }
}

fn app() -> App {
    App::new(|_, _| Box::new(TestHost))
}

fn tree(app: &App, window: WindowId) -> &Tree {
    app.runtime().window(window).unwrap().tree()
}

fn editor_input(app: &mut App, window: WindowId, event: impl FnOnce(&EditorSession<'_>) -> EditorEvent) {
    let input = event(&EditorSession::active(tree(app, window)).unwrap());
    assert!(app.dispatch(window, Input::Editor(input)).unwrap().handled);
}

fn select(app: &mut App, window: WindowId, selection: (usize, usize)) {
    editor_input(app, window, |session| EditorEvent::Select {
        session: session.id(),
        expected_rev: session.editor().document_rev(),
        selection,
    });
}

#[derive(Clone, Copy)]
struct DraftValue(Signal<String>);

impl EnvKey for Draft {
    type Value = DraftValue;
}

struct Draft;

fn document_app() -> AppDefinition {
    AppDefinition::new().state_schema("draft-v1").startup(|app| {
        app.build(|build| {
            let draft = build.persisted("draft", String::new);
            build.provide_env::<Draft>(DraftValue(draft));
        })
    })
}

fn document_window(key: &str) -> WindowDefinition {
    WindowDefinition::new(WindowOptions { persistence_key: Some(key.into()), ..Default::default() }, |build| {
        let DraftValue(draft) = build.env_key::<Draft>().unwrap();
        vstack().overflow_y(Overflow::Scroll).id("port").child(input().test_id("draft").bind_value(draft))
    })
}

#[test]
fn restart_state_roundtrips_and_restores_keyed_windows_through_normal_input() {
    let definition = document_app().window(document_window("main")).window(document_window("second"));
    let mut before = app();
    let windows = definition.launch(&mut before, None).unwrap();
    let [main, second] = windows[..] else { panic!("two startup windows") };
    let geometry =
        WindowGeometry { position: Some(Point::new(20.0, 50.0)), size: Size::new(800.0, 600.0), scale: 1.0, ..WindowGeometry::default() };
    before.dispatch(main, Input::Host(HostReply::GeometryChanged(geometry))).unwrap();
    for (window, y) in [(main, 140.0), (second, 34.0)] {
        let port = tree(&before, window).named_nodes("port")[0];
        before.update_window(window, |write| write.scroll_to(port, Vec2::new(0.0, y))).unwrap();
    }
    let node = tree(&before, main).test_ids("draft")[0];
    let target = tree(&before, main).guard(node);
    before.dispatch(main, Input::Host(HostReply::FocusChanged { target: Some(target), visible: false })).unwrap();
    editor_input(&mut before, main, |session| EditorEvent::Edit {
        session: session.id(),
        expected_rev: session.editor().document_rev(),
        edit: TextEdit::Insert { text: "draft text".into(), replacement: None },
    });
    select(&mut before, main, (7, 2));

    let snapshot = before.export_dev_restart();
    assert!(snapshot.dev.is_some());
    assert!(before.export_persisted().dev.is_none());
    let encoded = serde_json::to_string(&snapshot).unwrap();
    let snapshot_after_transport = serde_json::from_str(&encoded).unwrap();
    assert_eq!(snapshot, snapshot_after_transport);
    let definition = document_app().window(document_window("second")).window(document_window("main"));
    let mut after = app();
    let windows = definition.launch(&mut after, Some(snapshot_after_transport)).unwrap();
    let [second, main] = windows[..] else { panic!("two startup windows") };
    assert_eq!(after.runtime().window(main).unwrap().window_geometry(), geometry);
    for (window, y) in [(main, 140.0), (second, 34.0)] {
        let tree = tree(&after, window);
        assert_eq!(tree.scroll(tree.named_nodes("port")[0]).unwrap().offset, Vec2::new(0.0, y));
    }
    let editor = EditorSession::active(tree(&after, main)).unwrap();
    assert_eq!(editor.editor().value(), "draft text");
    assert_eq!(editor.editor().selection(), (7, 2));
    let focused = tree(&after, main).node(editor.id().node).unwrap();
    assert!(!focused.state.contains(State::FOCUS_VISIBLE));
    assert!(tree(&after, second).focus().is_none());
}

fn single_editor(secure: bool, content_type: TextContentType) -> AppDefinition {
    AppDefinition::new().window(WindowDefinition::new(WindowOptions::default(), move |_| {
        input().id("field").secure(secure).content_type(content_type).value("private draft".to_owned())
    }))
}

#[test]
fn sensitive_editor_selection_never_travels_in_restart_state() {
    for (secure, content_type) in [(true, TextContentType::None), (false, TextContentType::OneTimeCode)] {
        let mut before = app();
        let window = single_editor(secure, content_type).launch(&mut before, None).unwrap()[0];
        before.update_window(window, |write| write.focus("field")).unwrap();
        select(&mut before, window, (8, 1));
        let snapshot = before.export_dev_restart();
        let json = serde_json::to_string(&snapshot).unwrap();
        assert!(!json.contains("selection"));
        assert!(!json.contains("private draft"));

        let mut after = app();
        let window = single_editor(false, TextContentType::None).launch(&mut after, Some(snapshot)).unwrap()[0];
        let editor = EditorSession::active(tree(&after, window)).unwrap();
        assert_ne!(editor.editor().selection(), (8, 1));
    }
}

#[test]
fn ambiguous_targets_and_schema_changes_drop_transient_state() {
    let mut before = app();
    let window = single_editor(false, TextContentType::None).launch(&mut before, None).unwrap()[0];
    before.update_window(window, |write| write.focus("field")).unwrap();
    select(&mut before, window, (8, 1));
    let snapshot = before.export_dev_restart();

    let mut secure_target = app();
    let window = single_editor(true, TextContentType::None).launch(&mut secure_target, Some(snapshot.clone())).unwrap()[0];
    let editor = EditorSession::active(tree(&secure_target, window)).unwrap();
    assert_ne!(editor.editor().selection(), (8, 1));

    let mut persisted_only = app();
    assert!(persisted_only.import_persisted(snapshot.clone()));
    let window = single_editor(false, TextContentType::None).launch(&mut persisted_only, None).unwrap()[0];
    assert!(tree(&persisted_only, window).focus().is_none());

    let duplicate = || input().id("field").value("private draft".to_owned());
    let definition = AppDefinition::new()
        .window(WindowDefinition::new(WindowOptions::default(), move |_| vstack().child(duplicate()).child(duplicate())));
    let mut ambiguous = app();
    let window = definition.launch(&mut ambiguous, Some(snapshot.clone())).unwrap()[0];
    assert!(tree(&ambiguous, window).focus().is_none());

    let mut changed_schema = app();
    let window = single_editor(false, TextContentType::None).state_schema("v2").launch(&mut changed_schema, Some(snapshot)).unwrap()[0];
    assert!(tree(&changed_schema, window).focus().is_none());
}
