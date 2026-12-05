#![cfg(any(unix, windows))]

#[path = "../../../hosts/octara-host-tui/src/tests/mock.rs"]
mod mock;

use mock::Mock;
use octara::prelude::*;
use octara_host_tui::*;
use octara_kit::{DialogState, SplitPaneOptions, SplitPaneState, SplitPaneValue, button, dialog, list, list_item, split_pane};
use octara_markdown::{MarkdownComposer, MarkdownConfig, markdown_with};
use std::{cell::Cell as Slot, rc::Rc};

fn split_options() -> TuiOptions {
    TuiOptions {
        screen: ScreenMode::SplitFooter { max_live_rows: 24, exit: Default::default() },
        target_fps: 120,
        reduce_motion: true,
        ..TuiOptions::default()
    }
}

fn init<V: IntoView + 'static>(
    mock: &Mock,
    options: TuiOptions,
    capabilities: Capabilities,
    build: impl FnOnce(&mut BuildCx<'_>) -> V + 'static,
) -> TuiSession {
    let size = {
        let mut terminal = mock.0.borrow_mut();
        if options.screen == ScreenMode::AlternateScreen {
            terminal.apply(b"\x1b[?1049h\x1b[?1003h\x1b[?1006h");
        }
        terminal.apply(b"\x1b[?2004h\x1b[?1004h");
        (terminal.cols as u16, terminal.rows as u16)
    };
    TuiSession::new(options, capabilities, size, mock.clone(), build).unwrap()
}

fn close(session: &TuiSession, mock: &Mock, options: TuiOptions, _capabilities: Capabilities) {
    let mut terminal = mock.0.borrow_mut();
    terminal.apply(&session.exit_sequence());
    terminal.apply(b"\x1b[?2026l\x1b[?2004l\x1b[?1004l\x1b[?7h\x1b[0m\x1b[0 q\x1b[?25h");
    if options.screen == ScreenMode::AlternateScreen {
        terminal.apply(b"\x1b[?1006l\x1b[?1003l\x1b[?1049l");
    }
    assert!(terminal.visible);
    assert!(!(terminal.paste || terminal.focus || terminal.kitty || terminal.mouse || terminal.alternate || terminal.grapheme));
    assert_eq!(terminal.begins, terminal.ends);
}

fn deliver(session: &mut TuiSession, decoder: &mut InputDecoder, bytes: &[u8]) {
    let mut events = Vec::new();
    decoder.feed(bytes, &mut events);
    for event in events {
        session.event(event).unwrap();
    }
}

#[test]
fn scrollback_500_markdown_blocks_are_committed_once_with_live_footer() {
    let mock = Mock::new(64, 12);
    let opt = split_options();
    let cap = Capabilities::default();
    let signal = Rc::new(Slot::new(None));
    let save = signal.clone();
    let sink_slot = Rc::new(std::cell::RefCell::new(None));
    let save_sink = sink_slot.clone();
    let mut session = init(&mock, opt, cap, move |build| {
        let n = build.signal(0_usize);
        save.set(Some(n));
        *save_sink.borrow_mut() = build.env_key::<octara::tui::TuiScrollbackKey>();
        vstack().child(text(move |read: &mut ReadCx<'_>| format!("Live {}", read.get(n))))
    });
    let sink = sink_slot.borrow_mut().take().unwrap();
    let signal = signal.get().unwrap();
    for i in 1..=500 {
        sink.commit(scoped(move |build| markdown_with(build, format!("**Completed {i:03}**"), MarkdownConfig::compact())));
        session.app_mut().update(|w| w.set(signal, i)).unwrap();
    }
    let terminal = mock.0.borrow();
    let expected = (1..=500).map(|i| format!("Completed {i:03}")).collect::<Vec<_>>();
    let actual = terminal.all_text().into_iter().filter(|line| line.starts_with("Completed")).collect::<Vec<_>>();
    assert_eq!(actual, expected);
    assert!(terminal.screen().contains(&"Live 500".to_owned()));
    assert_eq!(terminal.writes, 501);
    assert_eq!(terminal.begins, terminal.ends);
}

#[test]
fn alt_screen_routes_sgr_mouse_to_list_and_dialog_then_restores() {
    let mock = Mock::new(80, 24);
    mock.0.borrow_mut().apply(b"shell history");
    let opt = TuiOptions { screen: ScreenMode::AlternateScreen, units: UnitScale::LogicalPx, ..split_options() };
    let cap = Capabilities::default();
    let mut session = init(&mock, opt, cap, |build| {
        let modal = DialogState::new(build, false);
        let panes = SplitPaneState::new(build, SplitPaneValue::new(200.0), SplitPaneOptions::default());
        let rows = build.derive_list(|_| (0..64).map(|i| (i, format!("Item {i:02}"))).collect::<Vec<_>>());
        split_pane(panes)
            .fill()
            .primary(list().fill().child(virtual_each(rows, VirtualOptions::default(), move |build, _, label| {
                list_item(text(move |read: &mut ReadCx<'_>| read.with(label, Clone::clone)))
                    .on_tap(move |write| modal.set_open(write, true))
                    .build(build)
            })))
            .style_divider(|p| p.width(8))
            .secondary(vstack().child(text("Details")).child(dialog(modal).title("Selected item").content(|_| button("OK"))))
            .build(build)
    });
    let position = {
        let terminal = mock.0.borrow();
        terminal.screen().iter().enumerate().find_map(|(row, line)| line.find("Item 00").map(|col| (col, row))).unwrap()
    };
    let mut decoder = InputDecoder::default();
    let (x, y) = (position.0 + 1, position.1 + 1);
    deliver(&mut session, &mut decoder, format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m").as_bytes());
    assert!(mock.0.borrow().screen().iter().any(|line| line.contains("Selected item")));
    deliver(&mut session, &mut decoder, b"\x1b[27u");
    assert!(!mock.0.borrow().screen().iter().any(|line| line.contains("Selected item")));
    let window = session.app().runtime().window(session.window()).unwrap();
    assert!(window.tree().nodes().all(|(_, node)| !node.flags.contains(octara::tree::NodeFlags::EXITING)));
    deliver(&mut session, &mut decoder, b"\x03");
    assert!(!session.is_open());
    close(&session, &mock, opt, cap);
    assert_eq!(mock.0.borrow().line(0), "shell history");
}

#[test]
fn composer_completion_and_newline_are_retained_edits() {
    let mock = Mock::new(85, 24);
    let saved = Rc::new(Slot::new(None));
    let slot = saved.clone();
    let opt = TuiOptions { units: UnitScale::LogicalPx, ..split_options() };
    let mut session = init(&mock, opt, Capabilities::default(), move |build| {
        let value = build.signal(String::new());
        slot.set(Some(value));
        let composer = MarkdownComposer::bind(build, value);
        composer.editor(build, textarea().rows(2, 4).autofocus().fill_width(), |_, query| match query.trigger {
            '@' => vec![octara_markdown::Completion::new("README", "local:README")],
            '/' => vec![octara_markdown::Completion::action("/help", "help")],
            _ => vec![],
        })
    });
    let mut decoder = InputDecoder::default();
    deliver(&mut session, &mut decoder, b"@");
    assert!(mock.0.borrow().screen().iter().any(|line| line.contains("README")));
    deliver(&mut session, &mut decoder, b"\r\n/");
    assert!(mock.0.borrow().screen().iter().any(|line| line.contains("/help")));
    deliver(&mut session, &mut decoder, b"\r");
    let value = saved.get().unwrap();
    assert_eq!(session.app_mut().update(|w| w.get(value)).unwrap(), "[README](local:README)\n");
}

#[test]
fn cjk_wrap_and_completion_render_only_the_visible_token() {
    use octara::runtime::HostEngine;
    let mock = Mock::new(85, 16);
    let mut session = init(&mock, split_options(), Capabilities::default(), |build| {
        let value = build.signal(String::new());
        let composer = MarkdownComposer::bind(build, value);
        composer.editor(build, textarea().rows(2, 4).width(6).autofocus(), |_, query| {
            (query.trigger == '@').then(|| octara_markdown::Completion::new("文書", "local://README")).into_iter().collect()
        })
    });
    let mut decoder = InputDecoder::default();
    deliver(&mut session, &mut decoder, "中中中\x1b[13;2u@\r".as_bytes());
    let terminal = mock.0.borrow();
    assert!(terminal.screen().iter().any(|row| row == "文書"));
    assert!(terminal.screen().iter().all(|row| !row.contains("local://")));
    let window = session.app().runtime().window(session.window()).unwrap();
    let tree = window.tree();
    let engine = window.host_engine::<TuiHostEngine>().unwrap();
    let focus = tree.focus().unwrap();
    let caret = engine.caret_rect(tree, focus).unwrap();
    assert_eq!(caret.x, 4.0);
    assert_eq!(terminal.cursor.0, 4);
    let geometry = engine.text_geometry(tree, focus).unwrap();
    assert_eq!(geometry.lines[0].fragments.len(), 3);
    assert!(geometry.lines.iter().any(|line| line.fragments.len() == 2 && line.rect.y == caret.y));
}

#[test]
fn monochrome_toggle_keeps_a_keyboard_focus_attribute() {
    let mock = Mock::new(30, 8);
    let mut session = init(&mock, split_options(), Capabilities { color: ColorTier::NoColor, ..Default::default() }, |build| {
        let checked = build.signal(true);
        vstack().child(octara_kit::checkbox(checked.into()).label("Send"))
    });
    deliver(&mut session, &mut InputDecoder::default(), b"\t");
    let terminal = mock.0.borrow();
    assert!(terminal.screen().iter().any(|line| line.contains("[✓]")), "{:?}", terminal.screen());
    assert!(terminal.styled(0, 0).contains('7'), "{:?}", terminal.screen());
}

#[test]
fn terminal_kit_sticky_bottom_releases_on_upward_wheel_and_can_resume() {
    use octara_tui_kit::scroll_box;
    let mock = Mock::new(32, 8);
    let signal = Rc::new(Slot::new(None));
    let save = signal.clone();
    let mut session = init(&mock, TuiOptions { reduce_motion: true, ..TuiOptions::default() }, Capabilities::default(), move |build| {
        let lines = build.signal(20_usize);
        let port = scroll_box(build, "activity", true);
        save.set(Some((lines, port.is_pinned_bottom())));
        vstack().fill().child(
            port.view(
                build,
                text(move |read: &mut ReadCx<'_>| (1..=read.get(lines)).map(|i| format!("Line {i:02}")).collect::<Vec<_>>().join("\n"))
                    .fill_width(),
            ),
        )
    });
    let (lines, pinned) = signal.get().unwrap();
    assert!(mock.0.borrow().screen().iter().any(|row| row.contains("Line 20")), "{:?}", mock.0.borrow().screen());
    deliver(&mut session, &mut InputDecoder::default(), b"\x1b[<64;4;3M");
    assert!(!session.app_mut().update(|write| write.get(pinned)).unwrap());
    let above = mock.0.borrow().line(0);
    session.app_mut().update(|write| write.set(lines, 23)).unwrap();
    assert_eq!(mock.0.borrow().line(0), above);
    assert!(!mock.0.borrow().screen().iter().any(|row| row.contains("Line 23")));
    let window = session.window();
    session.app_mut().update_window(window, |write| write.scroll_to_end("activity")).unwrap();
    assert!(session.app_mut().update(|write| write.get(pinned)).unwrap());
    assert!(mock.0.borrow().screen().iter().any(|row| row.contains("Line 23")));
}

#[test]
fn terminal_kit_command_palette_search_and_console_logs_work_in_one_window() {
    use octara::tui::TuiConsoleLogKey;
    use octara_tui_kit::{Command, command_palette, console_overlay};
    let mock = Mock::new(80, 24);
    let activated = Rc::new(Slot::new(false));
    let save = activated.clone();
    let mut session = init(&mock, TuiOptions { reduce_motion: true, ..TuiOptions::default() }, Capabilities::default(), move |build| {
        build.env_key::<TuiConsoleLogKey>().unwrap().log("runtime connected");
        let value = build.signal(String::new());
        let owner = vstack().fill().child(input().bind_value(value).autofocus()).on_command("theme", move |_| save.set(true));
        let owner = command_palette(
            build,
            owner,
            [
                Command::new("Theme switch", "theme").group("Appearance").shortcut("F2"),
                Command::new("Open files", "files").group("Workspace"),
            ],
        );
        console_overlay(build, owner)
    });
    let mut decoder = InputDecoder::default();
    deliver(&mut session, &mut decoder, b"\x10ts");
    let screen = mock.0.borrow().screen();
    assert!(screen.iter().any(|row| row.contains("Theme switch")), "{screen:?}");
    assert!(!screen.iter().any(|row| row.contains("Open files")), "{screen:?}");
    deliver(&mut session, &mut decoder, b"\r");
    assert!(activated.get());
    deliver(&mut session, &mut decoder, b"\x1b[24~");
    let screen = mock.0.borrow().screen();
    assert!(screen.iter().any(|row| row.contains("runtime connected")), "{screen:?}");
}

#[test]
fn terminal_kit_diff_switches_with_resize_and_markdown_preserves_semantics() {
    use octara_tui_kit::{DiffOptions, DiffSource, diff_view, markdown_view};
    let mock = Mock::new(90, 20);
    let mut session = init(&mock, TuiOptions::default(), Capabilities::default(), |build| {
        vstack()
            .fill()
            .child(diff_view(build, DiffSource::Pair { old: "old value".into(), new: "new value".into() }, DiffOptions::default()))
            .child(markdown_view(build, "> Quote 短\n\n- [x] Done\n\n| A | B |\n|--|--:|\n| one | [link](https://example.test) |"))
    });
    let narrow = mock.0.borrow().screen();
    assert!(narrow.iter().any(|row| row.contains("old value") && !row.contains("new value")), "{narrow:?}");
    assert!(narrow.iter().any(|row| row.contains("[✓]")), "{narrow:?}");
    {
        use unicode_width::UnicodeWidthStr;
        let terminal = mock.0.borrow();
        let (row, line, start) = narrow
            .iter()
            .enumerate()
            .find_map(|(row, line)| line.find("link").map(|start| (row, line, start)))
            .unwrap_or_else(|| panic!("{narrow:?}"));
        assert_eq!(terminal.href(line[..start].width(), row), "https://example.test");
        let (row, line, start) = narrow.iter().enumerate().find_map(|(row, line)| line.find("短").map(|start| (row, line, start))).unwrap();
        assert!(terminal.continuation(line[..start].width() + 1, row));
    }

    mock.0.borrow_mut().resize(110, 20);
    session.event(TerminalEvent::Resize(110, 20)).unwrap();
    let wide = mock.0.borrow().screen();
    assert!(wide.iter().any(|row| row.contains("old value") && row.contains("new value")), "{wide:?}");
}

#[test]
fn split_footer_completion_menu_uses_cell_geometry() {
    use octara_tui_kit::{completion_menu, text_area};
    let mock = Mock::new(48, 12);
    let value = Rc::new(Slot::new(None));
    let save = value.clone();
    let mut session = init(&mock, split_options(), Capabilities::default(), move |build| {
        let draft = build.signal(String::new());
        save.set(Some(draft));
        let composer = MarkdownComposer::bind(build, draft);
        composer.editor_with_completion_menu(
            build,
            text_area(draft).rows(2, 4).autofocus(),
            |_, query| if query.trigger == '/' { vec![octara_markdown::Completion::action("/help", "help")] } else { Vec::new() },
            |_, _| {},
            |_, item, _| text(move |read: &mut ReadCx<'_>| read.with(item, |item| item.label.clone())).height(1),
            completion_menu(),
        )
    });
    let mut decoder = InputDecoder::default();
    deliver(&mut session, &mut decoder, b"/");
    assert!(mock.0.borrow().screen().iter().any(|line| line.contains("/help")));
    deliver(&mut session, &mut decoder, b"\r");
    assert!(session.app_mut().update(|write| write.get(value.get().unwrap())).unwrap().is_empty());
}

#[test]
fn search_uses_retained_text_and_marks_the_active_match() {
    use octara_tui_kit::scroll_box;
    let mock = Mock::new(60, 10);
    let captured = Rc::new(Slot::new(None));
    let save = captured.clone();
    let mut session = init(&mock, TuiOptions::default(), Capabilities::default(), move |build| {
        let draft = build.signal(String::new());
        save.set(Some(draft));
        let port = scroll_box(build, "search-test", false);
        let search = port.search().clone();
        build.on_chord(Chord { key: Key::Char('f'), modifiers: Modifiers::CTRL, platform_mod: false }, move |write| search.open(write));
        let content = vstack().child(text("First Alpha")).child(text("Second alpha"));
        vstack().fill().child(port.view(build, content).height(8).shrink(0.0)).child(
            input().bind_value(draft).height(1).shrink(0.0).placeholder("Search restores focus here").test_id("search-draft").autofocus(),
        )
    });
    let mut decoder = InputDecoder::default();
    deliver(&mut session, &mut decoder, b"\x06alpha");
    assert!(mock.0.borrow().screen().iter().any(|line| line.contains("1/2")), "{:?}", mock.0.borrow().screen());
    deliver(&mut session, &mut decoder, b"\r");
    assert!(mock.0.borrow().screen().iter().any(|line| line.contains("2/2")), "{:?}", mock.0.borrow().screen());
    let window = session.app().runtime().window(session.window()).unwrap();
    let tree = window.tree();
    let [region] = tree.named_nodes("search-test") else { panic!("missing search region") };
    let matches = tree.find_text(*region, "alpha", false);
    assert_eq!(matches.len(), 2);
    assert!(tree.search_marks(matches[1].node).any(|mark| mark.active));
    deliver(&mut session, &mut decoder, b"\x1b[27uStored");
    let draft = captured.get().unwrap();
    assert_eq!(session.app_mut().update(|write| write.get(draft)).unwrap(), "Stored");
}

#[test]
fn composer_submits_exact_attachment_bytes_without_expanding_the_input() {
    use octara_tui_kit::{Composer, ComposerAttachment, PasteAttachmentPolicy, text_area};
    let mock = Mock::new(68, 10);
    let output = Rc::new(std::cell::RefCell::new(None));
    let saved = output.clone();
    let mut session = init(&mock, TuiOptions::default(), Capabilities::default(), move |build| {
        let value = build.signal("Draft".to_owned());
        let composer = Composer::new(build, value, PasteAttachmentPolicy::default());
        let area = composer.editor(text_area(value).rows(2, 4).autofocus().on_key(move |write, key| {
            if key.key == Key::Enter && key.modifiers.is_empty() {
                *saved.borrow_mut() = Some(composer.take_submission(write));
                true
            } else {
                false
            }
        }));
        composer.view(build, area)
    });
    let mut decoder = InputDecoder::default();
    let original = "one\r\ntwo\r\nthree\r\nfour\r\nfive";
    deliver(&mut session, &mut decoder, format!("\x1b[200~{original}\x1b[201~").as_bytes());
    assert!(mock.0.borrow().screen().iter().any(|line| line.contains("Pasted text #1")), "{:?}", mock.0.borrow().screen());
    deliver(&mut session, &mut decoder, b"\r");
    let (text, attachments) = output.borrow_mut().take().unwrap();
    assert_eq!(text, "Draft");
    assert_eq!(attachments, [ComposerAttachment::PastedText { id: 1, content: original.to_owned(), lines: 5, bytes: original.len() }]);
}

#[test]
fn table_mounts_a_visible_band_and_sorts_with_its_fixed_header() {
    use octara_tui_kit::{ColumnSize, DataColumn, data_table};
    let mock = Mock::new(32, 8);
    let mut session = init(&mock, TuiOptions::default(), Capabilities::default(), move |build| {
        let rows = build.derive_list(|_| (0..10_000).map(|index| (index, vec![format!("Item {index:05}"), index.to_string()])).collect());
        let selected = build.signal(None);
        data_table(
            build,
            "table-test",
            rows,
            vec![DataColumn::new("Name", ColumnSize::Fill), DataColumn::new("Count", ColumnSize::Fixed(12))],
            selected,
        )
    });
    let window = session.app().runtime().window(session.window()).unwrap();
    assert!(window.tree().nodes().count() < 300);
    assert_eq!(mock.0.borrow().line(1), "▔".repeat(32));
    assert!(mock.0.borrow().screen().iter().any(|line| line.contains("Item 00000")));
    let mut decoder = InputDecoder::default();
    deliver(&mut session, &mut decoder, b"\x1b[<0;23;1M\x1b[<0;23;1m\x1b[<0;23;1M\x1b[<0;23;1m");
    assert!(mock.0.borrow().line(0).contains("Count ↓"));
    assert!(mock.0.borrow().screen().iter().any(|line| line.contains("Item 09999")), "{:?}", mock.0.borrow().screen());
}

#[test]
fn terminal_theme_override_reacts_within_the_next_commit() {
    use octara_tui_kit::{TuiTheme, TuiThemeKey};
    let mock = Mock::new(20, 6);
    let saved = Rc::new(Slot::new(None));
    let sink = saved.clone();
    let mut session =
        init(&mock, TuiOptions::default(), Capabilities { color: ColorTier::TrueColor, ..Default::default() }, move |build| {
            let mut initial = TuiTheme::for_scheme(ColorScheme::Dark);
            initial.primary = rgb(0x123456);
            let theme = build.signal(initial);
            sink.set(Some(theme));
            build.provide_env::<TuiThemeKey>(theme.read_only());
            text("Theme").style_in_env(|read, env, patch| patch.foreground(TuiTheme::read(read, env).primary))
        });
    assert!(mock.0.borrow().styled(0, 0).contains("38;2;18;52;86"), "{}", mock.0.borrow().styled(0, 0));
    let appearance = saved.get().unwrap();
    session
        .app_mut()
        .update(|write| {
            let mut theme = write.get(appearance);
            theme.primary = rgb(0x654321);
            write.set(appearance, theme);
        })
        .unwrap();
    assert!(mock.0.borrow().styled(0, 0).contains("38;2;101;67;33"), "{}", mock.0.borrow().styled(0, 0));
}

#[test]
fn drag_on_the_hairline_divider_changes_pane_width() {
    use octara_tui_kit::split_pane;
    let mock = Mock::new(48, 10);
    let mut session =
        init(&mock, TuiOptions::default(), Capabilities::default(), |_| split_pane(text("primary"), text("secondary"), 20.0_f32));
    let initial = mock.0.borrow().line(0);
    let divider = initial.find('│').unwrap();
    let (start, end) = (divider + 1, divider + 7);
    let mut decoder = InputDecoder::default();
    deliver(
        &mut session,
        &mut decoder,
        format!("\x1b[<0;{start};2M\x1b[<32;{end};2M\x1b[<32;{};2M\x1b[<0;{};2m", end + 1, end + 1).as_bytes(),
    );
    assert!(mock.0.borrow().line(0).find('│').unwrap() > divider, "{:?}", mock.0.borrow().screen());
}

#[test]
fn composer_accepts_an_image_as_a_lossless_attachment() {
    use octara::Input;
    use octara::model::input::HostReply;
    use octara_tui_kit::{Composer, ComposerAttachment, PasteAttachmentPolicy, text_area};
    let mock = Mock::new(64, 10);
    let saved = Rc::new(Slot::new(None));
    let sink = saved.clone();
    let mut session = init(&mock, TuiOptions::default(), Capabilities::default(), move |build| {
        let value = build.signal(String::new());
        let composer = Composer::new(build, value, PasteAttachmentPolicy::default());
        sink.set(Some(composer));
        let area = composer.editor(text_area(value).autofocus());
        composer.view(build, area)
    });
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.extend_from_slice(&2_u32.to_be_bytes());
    png.extend_from_slice(&3_u32.to_be_bytes());
    let window = session.window();
    session
        .app_mut()
        .dispatch(
            window,
            Input::Host(HostReply::Paste(PasteEvent {
                items: vec![ClipboardItem::Image { media_type: "image/png".into(), bytes: png.clone() }],
            })),
        )
        .unwrap();
    assert!(mock.0.borrow().screen().iter().any(|line| line.contains("Image #1 · 2×3 PNG")));
    let (text, attachments) = session.app_mut().update_window(window, |write| saved.get().unwrap().take_submission(write)).unwrap();
    assert!(text.is_empty());
    assert_eq!(attachments, [ComposerAttachment::Image { id: 1, png_bytes: png, width: 2, height: 3 }]);
}
