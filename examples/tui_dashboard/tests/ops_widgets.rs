use octara::{
    StateList,
    prelude::*,
    tui::{ClipboardOutcome, ClipboardSink, TuiClipboardKey},
};
use octara_host_tui::{Capabilities, TuiOptions, testing::TestHarness};
use octara_tui_kit::{KeyValue, LogDetails, LogEntry, LogLevel, filter_bar, log_viewer};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

fn screen(harness: &TestHarness) -> String {
    harness.snapshot().unwrap().plain_text()
}

fn click_text(harness: &mut TestHarness, text: &str) {
    let frame = screen(harness);
    let (row, col) = frame
        .lines()
        .enumerate()
        .find_map(|(row, line)| line.find(text).map(|col| (row, line[..col].chars().count())))
        .unwrap_or_else(|| panic!("could not find {text:?} in:\n{frame}"));
    harness.click(col, row).unwrap();
}

fn append(harness: &mut TestHarness, rows: StateList<usize, LogEntry>, key: usize, message: &str) {
    harness
        .session_mut()
        .app_mut()
        .update(|write| {
            write.push_row(rows, key, LogEntry::new(LogLevel::Info, message));
        })
        .unwrap();
}

#[test]
fn log_viewer_virtualizes_and_follows_a_hundred_thousand_rows() {
    let list = Rc::new(Cell::new(None));
    let initial = 100_001;
    let mut harness = TestHarness::new(TuiOptions::default(), Capabilities::default(), (64, 12), {
        let list = list.clone();
        move |build| {
            let rows = build.list_from((0..initial).map(|key| (key, LogEntry::new(LogLevel::Info, format!("record {key}")))));
            list.set(Some(rows));
            log_viewer(build, "logs", rows)
        }
    })
    .unwrap();
    let rows = list.get().unwrap();
    let session = harness.session_mut();
    let window = session.window();
    session.app_mut().update_window(window, |write| write.focus("logs")).unwrap();
    let tree = session.app().window(window).unwrap().runtime().tree();
    let port = tree.test_ids("logs")[0];
    assert!(tree.children(port).len() < 50);
    assert!(screen(&harness).contains("record 100000"), "{}", screen(&harness));

    append(&mut harness, rows, initial, "first live append");
    assert!(screen(&harness).contains("first live append"), "{}", screen(&harness));
    harness.input(b"\x1b[5~").unwrap();
    let history = screen(&harness);
    assert!(!history.contains("first live append"), "{history}");
    append(&mut harness, rows, initial + 1, "append while reading history");
    assert_eq!(screen(&harness), history);

    harness.input(b" \x1b[F").unwrap();
    assert!(screen(&harness).contains("Paused"), "{}", screen(&harness));
    assert!(screen(&harness).contains("append while reading history"), "{}", screen(&harness));
    append(&mut harness, rows, initial + 2, "append while paused");
    assert!(!screen(&harness).contains("append while paused"), "{}", screen(&harness));
    harness.input(b" ").unwrap();
    assert!(screen(&harness).contains("append while paused"), "{}", screen(&harness));
    append(&mut harness, rows, initial + 3, "second live append");
    assert!(screen(&harness).contains("second live append"), "{}", screen(&harness));
    harness.input(b"/").unwrap();
    harness.paste("record 25000").unwrap();
    let filtered = screen(&harness);
    assert!(filtered.contains("record 25000"), "{filtered}");
    assert!(!filtered.contains("second live append"), "{filtered}");
}

#[test]
fn log_semantics_filters_the_same_virtual_rows_as_the_keyboard() {
    let mut harness = TestHarness::new(TuiOptions::default(), Capabilities::default(), (44, 7), |build| {
        let rows = build.list_from([(0, LogEntry::new(LogLevel::Warn, "Timed out")), (1, LogEntry::new(LogLevel::Info, "Ready"))]);
        log_viewer(build, "worker-log", rows)
    })
    .unwrap();
    let session = harness.session_mut();
    let snapshot = session.semantic_snapshot().unwrap();
    let port = snapshot.nodes.iter().find(|node| node.key.as_deref() == Some("worker-log")).unwrap();
    let field = snapshot.nodes.iter().find(|node| node.key.as_deref() == Some("worker-log-filter")).unwrap();
    assert_eq!(field.role, SemanticRole::Input);
    assert_eq!(port.data.as_ref().unwrap()["matching"], 2);
    let action = SemanticAction::Invoke { command: "filter".into(), args: Some("Timed out".into()) };
    assert!(session.dispatch_semantic(port.target, action).unwrap().handled);
    let filtered = session.semantic_snapshot().unwrap();
    let port = filtered.nodes.iter().find(|node| node.target == port.target).unwrap();
    assert_eq!(port.data.as_ref().unwrap()["matching"], 1);
    assert!(screen(&harness).contains("Timed out"));
    assert!(!screen(&harness).contains("Ready"));
}

struct Clipboard(Rc<RefCell<Vec<String>>>);

impl ClipboardSink for Clipboard {
    fn copy(&self, text: &str) -> ClipboardOutcome {
        self.0.borrow_mut().push(text.to_owned());
        ClipboardOutcome::Confirmed
    }
}

#[test]
fn log_viewer_filters_expands_details_and_copies_full_values() {
    let copied = Rc::new(RefCell::new(Vec::new()));
    let full_value = "https://example.test/builds/with-a-url-longer-than-the-terminal-value-column";
    let mut harness = TestHarness::new(TuiOptions::default(), Capabilities::default(), (52, 10), {
        let copied = copied.clone();
        move |build| {
            build.provide_env::<TuiClipboardKey>(Rc::new(Clipboard(copied)));
            let rows = build.list_from([
                (
                    0,
                    LogEntry::new(LogLevel::Warn, "Worker stalled").with_details(LogDetails::Fields(
                        [KeyValue::new("job", "refresh-42"), KeyValue::new("endpoint", full_value)].into(),
                    )),
                ),
                (1, LogEntry::new(LogLevel::Info, "Worker started").with_details(LogDetails::Json("{\n  \"state\": \"ready\"\n}".into()))),
            ]);
            log_viewer(build, "logs", rows)
        }
    })
    .unwrap();
    let window = harness.session().window();
    harness.session_mut().app_mut().update_window(window, |write| write.focus("logs")).unwrap();
    harness.input(b"/worker stalled").unwrap();
    let filtered = screen(&harness);
    assert!(filtered.contains("Worker stalled"), "{filtered}");
    assert!(!filtered.contains("Worker started"), "{filtered}");
    assert!(filtered.contains("Live"), "{filtered}");
    harness.input(b"\x1b").unwrap();
    harness.expire_escape().unwrap();
    let tree = harness.session().app().window(window).unwrap().runtime().tree();
    assert_eq!(tree.focus(), Some(tree.test_ids("logs")[0]));

    click_text(&mut harness, "Worker stalled");
    let details = screen(&harness);
    assert!(details.contains("refresh-42"), "{details}");
    let column = |value| details.lines().find_map(|line| line.find(value)).unwrap();
    assert_eq!(column("refresh-42"), column("https://"));
    click_text(&mut harness, "https://");
    assert_eq!(*copied.borrow(), [full_value]);

    harness.session_mut().app_mut().update_window(window, |write| write.focus("logs")).unwrap();
    harness.input(b"/\x01\x7f").unwrap();
    harness.input(b"\x1b").unwrap();
    harness.expire_escape().unwrap();
    click_text(&mut harness, "INF");
    click_text(&mut harness, "Worker started");
    let details = screen(&harness);
    assert!(!details.contains("Worker stalled"), "{details}");
    assert!(details.contains("\"state\": \"ready\""), "{details}");
}

#[test]
fn filter_bar_binds_its_shortcut_and_keeps_the_query_on_enter() {
    let mut harness = TestHarness::new(TuiOptions::default(), Capabilities::default(), (40, 4), |build| {
        let query = build.signal(String::new());
        let filter = filter_bar("results", query);
        vstack()
            .child(filter.view())
            .child(filter.bind_content(text(move |read: &mut ReadCx<'_>| format!("Results for {}", read.get(query))).autofocus()))
    })
    .unwrap();
    harness.input(b"/status/failed\r").unwrap();
    assert!(screen(&harness).contains("Results for status/failed"), "{}", screen(&harness));
    let session = harness.session();
    let tree = session.app().window(session.window()).unwrap().runtime().tree();
    assert_eq!(tree.focus(), Some(tree.test_ids("results")[0]));
}
