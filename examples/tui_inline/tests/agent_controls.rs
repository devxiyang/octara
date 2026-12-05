use octara::prelude::*;
use octara_host_tui::{Capabilities, ColorTier, TuiOptions, testing::TestHarness};
use octara_tui_kit::{
    ApprovalDecision, Composer, ComposerOptions, ComposerSteering, PasteAttachmentPolicy, SparklineOptions, ThinkingSummary, approval_bar,
    composer_with_steering, metric_tile, sparkline, text_area, thinking_block,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

fn assert_semantic(run: &mut TestHarness, label: &str, role: SemanticRole, expanded: Option<bool>) {
    let outline = run.session_mut().semantic_snapshot().unwrap();
    assert!(
        outline.nodes.iter().any(|node| {
            node.label.as_deref() == Some(label)
                && node.role == role
                && node.data.as_ref().and_then(|data| data.get("expanded")).and_then(SemanticValue::as_bool) == expanded
        }),
        "Missing semantic entry for {label}"
    );
}

#[test]
fn running_composer_steers_and_stops_without_locking_the_draft() {
    let idle = Rc::new(RefCell::new(Vec::new()));
    let corrections = Rc::new(RefCell::new(Vec::new()));
    let idle_output = idle.clone();
    let steering_output = corrections.clone();
    let mut run = TestHarness::new(TuiOptions::default(), Capabilities::default(), (50, 10), move |build| {
        let running = build.signal(false);
        let draft = build.signal(String::new());
        let state = Composer::new(build, draft, PasteAttachmentPolicy::default());
        composer_with_steering(
            build,
            state,
            ComposerOptions::default(),
            ComposerSteering::new(
                running.read_only(),
                move |_, text, attachments| steering_output.borrow_mut().push((text, attachments)),
                move |write| write.set(running, false),
            ),
            move |_, field| {
                field.autofocus().on_key(move |write, event| {
                    if event.key != Key::Enter || !event.modifiers.is_empty() || write.get(running) {
                        return false;
                    }
                    idle_output.borrow_mut().push(state.take_submission(write).0);
                    write.set(running, true);
                    true
                })
            },
        )
    })
    .unwrap();
    let screen = |run: &TestHarness| run.snapshot().unwrap().plain_text();
    assert_semantic(&mut run, "Composer", SemanticRole::Region, None);
    assert!(screen(&run).contains("Enter ↵"));
    run.input(b"Plan").unwrap();
    assert!(screen(&run).contains("Send ↵"));
    run.input(b"\r").unwrap();
    assert_eq!(&*idle.borrow(), &["Plan"]);
    assert!(screen(&run).contains("Steer ↵ · Esc Stop"));

    run.input(b"\r").unwrap();
    assert!(corrections.borrow().is_empty());
    run.input(b"Limit scope\x1b[13;2uFirst pass\r").unwrap();
    assert_eq!(corrections.borrow()[0].0, "Limit scope\nFirst pass");
    assert!(!screen(&run).contains("Limit scope"));

    run.paste(&"attachment ".repeat(15)).unwrap();
    run.input(b"\r").unwrap();
    assert!(corrections.borrow()[1].0.is_empty());
    assert_eq!(corrections.borrow()[1].1.len(), 1);

    run.input(b"Keep this\x1b").unwrap();
    run.expire_escape().unwrap();
    let stopped = screen(&run);
    assert!(stopped.contains("Send ↵") && stopped.contains("Keep this"));
    assert!(!stopped.contains("Esc Stop"));
    assert_eq!(corrections.borrow().len(), 2);
}

#[test]
fn thought_disclosure_is_collapsed_and_reacts_to_summary_updates() {
    let saved = Rc::new(Cell::new(None));
    let summary = saved.clone();
    let mut run = TestHarness::new(TuiOptions::default(), Capabilities::default(), (48, 10), move |build| {
        let summary = build.signal(ThinkingSummary {
            elapsed: Duration::from_millis(4200),
            steps: ["Read the diff", "Check the tests", "Summarize the result"].map(str::to_owned).into(),
        });
        saved.set(Some(summary));
        vstack().child(thinking_block(build, summary.read_only())).child(text("Result"))
    })
    .unwrap();
    let collapsed = run.snapshot().unwrap().plain_text();
    assert_semantic(&mut run, "Thought 4.2s · 3 steps", SemanticRole::Button, Some(false));
    assert_eq!(collapsed.lines().next(), Some("▸ Thought 4.2s · 3 steps"));
    assert_eq!(collapsed.lines().nth(1), Some("Result"));
    assert!(!collapsed.contains("Read the diff"));
    run.click(3, 0).unwrap();
    let expanded = run.snapshot().unwrap();
    assert_semantic(&mut run, "Thought 4.2s · 3 steps", SemanticRole::Button, Some(true));
    assert!(expanded.plain_text().contains("▾ Thought 4.2s · 3 steps\n  Read the diff"));
    assert_eq!(expanded.cell(2, 1).unwrap().attributes, 2);

    run.session_mut()
        .app_mut()
        .update(|write| {
            write.set(
                summary.get().unwrap(),
                ThinkingSummary { elapsed: Duration::from_secs(5), steps: vec!["Review findings".to_owned()] },
            );
        })
        .unwrap();
    assert!(run.snapshot().unwrap().plain_text().contains("▾ Thought 5.0s · 1 step\n  Review findings"));
    run.input(b"\r").unwrap();
    let collapsed = run.snapshot().unwrap().plain_text();
    assert!(collapsed.contains("▸ Thought 5.0s · 1 step\nResult"));
    assert!(!collapsed.contains("Review findings"));
}

#[test]
fn approval_bar_keeps_content_interactive_and_routes_decisions() {
    let decisions = Rc::new(RefCell::new(Vec::new()));
    let output = decisions.clone();
    let mut run = TestHarness::new(TuiOptions::default(), Capabilities::default(), (54, 9), move |build| {
        let input = build.signal(String::new());
        vstack()
            .fill()
            .child(text("Diff stays visible").grow(1.0))
            .child(text_area(input).rows(1, 1).autofocus())
            .child(approval_bar("Apply these changes?", move |_, decision| output.borrow_mut().push(decision)))
    })
    .unwrap();
    assert_semantic(&mut run, "Approval required", SemanticRole::Region, None);
    assert_semantic(&mut run, "Always approve", SemanticRole::Button, None);
    run.input(b"yan").unwrap();
    let screen = run.snapshot().unwrap().plain_text();
    assert!(screen.contains("Diff stays visible") && screen.contains("yan"));
    assert!(screen.contains("Apply these changes?") && screen.contains("y Approve once"));
    assert!(decisions.borrow().is_empty());
    run.input(b"\tyan").unwrap();
    assert_eq!(&*decisions.borrow(), &[ApprovalDecision::ApproveOnce, ApprovalDecision::ApproveAlways, ApprovalDecision::Deny]);
    let (row, column) = screen
        .lines()
        .enumerate()
        .find_map(|(row, line)| line.split_once("n Deny").map(|(prefix, _)| (row, prefix.chars().count())))
        .unwrap();
    run.click(column, row).unwrap();
    assert_eq!(decisions.borrow().last(), Some(&ApprovalDecision::Deny));
    assert_eq!(decisions.borrow().len(), 4);
}

#[test]
fn metric_tile_and_sparkline_redraw_when_samples_change() {
    let saved = Rc::new(Cell::new(None));
    let samples = saved.clone();
    let mut run = TestHarness::new(
        TuiOptions::default(),
        Capabilities { color: ColorTier::TrueColor, ..Capabilities::default() },
        (30, 8),
        move |build| {
            let samples = build.signal(vec![1.0_f64, 5.0, 9.0]);
            saved.set(Some(samples));
            let options = SparklineOptions { columns: 12, rows: 3, warning_at_or_above: Some(5.0), danger_at_or_above: Some(9.0) };
            let value = move |read: &mut ReadCx<'_>| read.with(samples, |samples| format!("{}", samples.last().unwrap()));
            vstack()
                .child(metric_tile(build, "Queue", value, samples.read_only(), options))
                .child(sparkline(build, "Queue trend", samples.read_only(), options))
                .child(text("After charts"))
        },
    )
    .unwrap();
    assert_semantic(&mut run, "Queue", SemanticRole::Region, None);
    assert_semantic(&mut run, "Queue trend", SemanticRole::Media, None);
    let before = run.snapshot().unwrap();
    let header = before.plain_text();
    assert_eq!(header.lines().next(), Some("Queue      9"));
    assert_eq!(header.lines().nth(6), Some("After charts"));
    assert_eq!(before.cell(11, 1).unwrap().grapheme, "█");
    assert_eq!(before.cell(11, 3).unwrap().grapheme, "█");
    let danger = before.cell(11, 1).unwrap().foreground;
    assert_ne!(before.cell(10, 2).unwrap().foreground, danger);
    run.session_mut().app_mut().update(|write| write.set(samples.get().unwrap(), vec![6.0, 3.0, 2.0])).unwrap();
    let after = run.snapshot().unwrap();
    assert_eq!(after.plain_text().lines().next(), Some("Queue      2"));
    assert_eq!(after.cell(11, 1).unwrap().grapheme, " ");
    assert_eq!(after.cell(11, 2).unwrap().grapheme, "▁");
    assert_ne!(after.cell(9, 1).unwrap().foreground, danger);

    run.resize(8, 8).unwrap();
    let narrow = run.snapshot().unwrap();
    assert_eq!(narrow.cell(7, 2).unwrap().grapheme, "▁");
    assert_eq!(narrow.cell(7, 5).unwrap().grapheme, "▁");
}

#[test]
fn tappable_keybind_dispatches_the_mounted_command() {
    use octara_tui_kit::{KeybindAction, keybind_bar_actions};

    let mut harness = TestHarness::new(TuiOptions::default(), Capabilities::default(), (44, 7), |build| {
        let count = build.signal(0);
        vstack()
            .child(keybind_bar_actions(&[KeybindAction::new("Ctrl+F", "Find", "test.find")]))
            .child(text(move |read: &mut ReadCx<'_>| format!("Opened {}", read.get(count))))
            .on_command("test.find", move |write| write.update(count, |count| *count += 1))
    })
    .unwrap();
    let frame = harness.snapshot().unwrap().plain_text();
    let (row, col) = frame.lines().enumerate().find_map(|(row, line)| line.find("Find").map(|col| (row, col))).unwrap();
    harness.click(col, row).unwrap();
    assert!(harness.snapshot().unwrap().plain_text().contains("Opened 1"));
}

#[test]
fn panel_and_composer_tighten_after_resizing_below_sixty_columns() {
    use octara_tui_kit::{BorderStyle, composer, panel};

    let mut harness = TestHarness::new(TuiOptions::default(), Capabilities::default(), (60, 16), |build| {
        let draft = build.signal(String::from("Ready"));
        let composer_state = Composer::new(build, draft, PasteAttachmentPolicy::default());
        let editor = composer(build, composer_state, ComposerOptions::default(), |_, editor| editor.test_id("draft-position"));
        vstack().child(panel(BorderStyle::None, None).child(text("Panel content").test_id("panel-position"))).child(editor)
    })
    .unwrap();
    let position = |run: &TestHarness, id| {
        let session = run.session();
        let window = session.app().window(session.window()).unwrap();
        let window = window.runtime();
        window.geometry(window.tree().test_ids(id)[0]).unwrap().rect.x
    };
    assert_eq!(position(&harness, "panel-position"), 2.0);
    let wide = position(&harness, "draft-position");
    harness.resize(59, 16).unwrap();
    assert_eq!(position(&harness, "panel-position"), 1.0);
    assert_eq!(position(&harness, "draft-position"), wide - 1.0);
    harness.resize(60, 16).unwrap();
    assert_eq!(position(&harness, "draft-position"), wide);
}
