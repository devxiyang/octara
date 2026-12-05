use octara::prelude::*;
use octara::tui::TuiPaletteKey;
use octara_host_tui::{Capabilities, MouseEvent, TuiOptions, testing::TestHarness};
use octara_tui_kit::{ThemeSurfaceMode, TuiTheme, TuiThemeKey, markdown_view, scroll_box, text_area};
use std::time::Duration;

const MARKDOWN: &str = "# Overview\n\n## Details\n\n> [!NOTE]\n> Keep the body quiet.\n\n| 字段 | Value |\n| --- | --- |\n| 名称 | 一二三四五六 |\n\n```diff\n@@ -1 +1 @@\n-old line\n+new line\n```";

#[test]
fn markdown_uses_only_hairline_rules_and_stacks_cjk_tables_on_resize() {
    let mut run =
        TestHarness::new(TuiOptions::default(), Capabilities::default(), (72, 26), |build| markdown_view(build, MARKDOWN)).unwrap();
    let wide = run.snapshot().unwrap();
    let plain = wide.plain_text();
    assert!(plain.contains("字段  Value"), "{plain}");
    assert!(plain.contains("Keep the body quiet."), "{plain}");
    assert!(plain.contains("new line") && plain.contains("old line"), "{plain}");
    assert_eq!(plain.lines().filter(|line| line.starts_with('─')).count(), 2, "{plain}");
    assert!(!plain.contains("###") && !plain.contains("┌") && !plain.contains("┬"));
    wide.assert_golden(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/snapshots/markdown-wide.snap")).unwrap();
    run.resize(42, 30).unwrap();
    run.snapshot().unwrap().assert_golden(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/snapshots/markdown-narrow.snap")).unwrap();
    let narrow = run.snapshot().unwrap().plain_text();
    assert!(narrow.contains("字段: 名称") && narrow.contains("Value: 一二三四五六"), "{narrow}");
}

#[test]
fn adaptive_surface_reacts_to_live_background_without_painting_over_canvas() {
    let mut run = TestHarness::new(TuiOptions::default(), Capabilities::default(), (20, 4), |build| {
        assert!(build.env_key::<TuiPaletteKey>().is_some());
        let env = build.env();
        let theme =
            build.memo(move |read| TuiTheme::for_scheme(read.get(env.color_scheme)).with_surface_mode(ThemeSurfaceMode::TerminalAdaptive));
        build.provide_env::<TuiThemeKey>(theme);
        vstack()
            .fill()
            .style_in_env(|read, env, patch| patch.background(TuiTheme::read(read, env).canvas))
            .child(text("Surface").height(1).style_in_env(|read, env, patch| patch.background(TuiTheme::read(read, env).surface)))
    })
    .unwrap();
    let before = run.snapshot().unwrap().cell(0, 0).unwrap().background;
    run.input(b"\x1b[?997;2n\x1b]11;rgb:dddd/eeee/ffff\x07").unwrap();
    let after = run.snapshot().unwrap();
    assert_eq!(after.cell(0, 2).unwrap().background, None);
    assert_ne!(after.cell(0, 0).unwrap().background, before);
    assert!(after.cell(0, 0).unwrap().background.unwrap()[2] > 180);
}

#[test]
fn page_jump_samples_intermediate_rows_and_wheel_takes_control_immediately() {
    let mut run = TestHarness::new(TuiOptions::default(), Capabilities::default(), (25, 10), |build| {
        let port = scroll_box(build, "jump", false);
        port.view(build, vstack().children((0..40).map(|index| text(format!("Row {index:02}")).height(1).shrink(0.0)))).fill()
    })
    .unwrap();
    let window = run.session().window();
    run.session_mut().app_mut().update_window(window, |write| write.focus("jump")).unwrap();
    let first = |run: &TestHarness| {
        let text = run.snapshot().unwrap().plain_text();
        text.lines().next().unwrap()[4..6].parse::<usize>().unwrap()
    };
    assert_eq!(first(&run), 0);
    run.input(b"\x1b[6~").unwrap();
    assert_eq!(first(&run), 0);
    run.advance(Duration::from_millis(30)).unwrap();
    assert!((1..10).contains(&first(&run)), "{}", first(&run));
    let before = first(&run);
    run.mouse(2, 3, MouseEvent::Wheel { x: 0, y: -1 }, Modifiers::empty()).unwrap();
    assert_eq!(first(&run), before - 1);
    run.advance(Duration::from_millis(100)).unwrap();
    assert_eq!(first(&run), before - 1);
}

#[test]
fn clicking_soft_wrapped_cjk_editor_places_the_utf8_caret() {
    let draft = std::rc::Rc::new(std::cell::Cell::new(None));
    let saved = draft.clone();
    let mut run = TestHarness::new(TuiOptions::default(), Capabilities::default(), (13, 8), move |build| {
        let value = build.signal("甲乙丙丁戊己庚辛壬癸".to_owned());
        saved.set(Some(value));
        text_area(value).rows(3, 5).autofocus()
    })
    .unwrap();
    let snap = run.snapshot().unwrap();
    let (col, row) = (0..snap.rows)
        .flat_map(|row| (0..snap.columns).map(move |col| (col, row)))
        .find(|&(col, row)| snap.cell(col, row).is_some_and(|cell| cell.grapheme == "辛"))
        .unwrap();
    assert!(row > 0);
    run.click(col + 1, row).unwrap();
    run.input(b"!").unwrap();
    assert_eq!(run.session_mut().app_mut().update(|write| write.get(draft.get().unwrap())).unwrap(), "甲乙丙丁戊己庚辛!壬癸");
}

#[test]
fn search_brings_an_offscreen_match_into_a_tail_following_view() {
    let mut run = TestHarness::new(TuiOptions::default(), Capabilities::default(), (32, 10), |build| {
        let port = scroll_box(build, "transcript", true);
        let search = port.search().clone();
        build.on_chord(Chord { key: Key::Char('f'), modifiers: Modifiers::CTRL, platform_mod: false }, move |write| search.open(write));
        port.view(
            build,
            vstack().child(text("A needle on the first row")).children((0..40).map(|i| text(format!("Line {i}")).height(1).shrink(0.0))),
        )
        .fill()
    })
    .unwrap();
    assert!(!run.snapshot().unwrap().plain_text().contains("A needle"));
    run.input(b"\x06needle").unwrap();
    for _ in 0..6 {
        run.advance(Duration::from_millis(15)).unwrap();
    }
    let snapshot = run.snapshot().unwrap().plain_text();
    assert!(snapshot.contains("A needle"), "{snapshot}");
}
