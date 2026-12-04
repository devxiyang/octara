use crate::ScreenMode;
mod allocations;
mod compositor;
#[cfg(feature = "inline-images")]
mod graphics;
mod mock;
mod review;
mod selection;

use super::*;
use mock::Mock;
use octara::prelude::*;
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
        let terminal = mock.0.borrow();
        (terminal.cols as u16, terminal.rows as u16)
    };
    mock.0.borrow_mut().apply(&crate::tty::mode_sequences(options, capabilities, false).0);
    TuiSession::new(options, capabilities, size, mock.clone(), build).unwrap()
}

fn close(session: &TuiSession, mock: &Mock, options: TuiOptions, capabilities: Capabilities) {
    let mut terminal = mock.0.borrow_mut();
    terminal.apply(&session.exit_sequence());
    terminal.apply(&crate::tty::mode_sequences(options, capabilities, false).1);
    assert!(terminal.visible);
    assert!(!(terminal.paste || terminal.focus || terminal.kitty || terminal.mouse || terminal.alternate || terminal.grapheme));
    assert_eq!(terminal.begins, terminal.ends);
}

fn deliver(s: &mut TuiSession, d: &mut InputDecoder, bytes: &[u8]) {
    let mut events = Vec::new();
    d.feed(bytes, &mut events);
    for event in events {
        s.event(event).unwrap();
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
        session.flush_history().unwrap();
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
fn live_grows_and_shrinks_without_ghost_rows() {
    let mock = Mock::new(25, 12);
    let rows = Rc::new(Slot::new(None));
    let save = rows.clone();
    let mut session = init(&mock, split_options(), Capabilities::default(), move |build| {
        let size = build.signal(1);
        save.set(Some(size));
        text(move |read: &mut ReadCx<'_>| (1..=read.get(size)).map(|i| format!("Live row {i}")).collect::<Vec<_>>().join("\n"))
    });
    let size = rows.get().unwrap();
    for height in [8, 2] {
        session.app_mut().update(|write| write.set(size, height)).unwrap();
        let terminal = mock.0.borrow();
        let screen = terminal.screen();
        assert_eq!(screen.iter().filter(|row| !row.is_empty()).count(), height as usize);
        assert_eq!(screen[height as usize - 1], format!("Live row {height}"));
    }
}

#[test]
fn resize_during_stream_with_wrapped_composer_never_replays_history() {
    let mock = Mock::new(42, 12);
    let mut session = init(&mock, split_options(), Capabilities::default(), |build| {
        let sink = build.env_key::<octara::tui::TuiScrollbackKey>().unwrap();
        sink.commit(text("Completed tool"));
        let input = build.signal(String::new());
        vstack()
            .fill_width()
            .child(text("The current streaming Markdown tail"))
            .child(textarea().bind_value(input).rows(2, 5).fill_width().autofocus())
    });
    let mut decoder = InputDecoder::default();
    deliver(&mut session, &mut decoder, b"\x1b[200~prompt on first line\nsecond line wraps over columns\x1b[201~");
    for (cols, rows) in [(20, 9), (55, 16), (25, 8), (42, 12)] {
        let before = mock.0.borrow().writes;
        mock.0.borrow_mut().resize(cols, rows);
        session.event(TerminalEvent::Resize(cols as u16, rows as u16)).unwrap();
        let terminal = mock.0.borrow();
        assert_eq!(terminal.writes, before + 1);
        assert_eq!(terminal.all_text().iter().filter(|row| row.as_str() == "Completed tool").count(), 1);
        assert!(terminal.visible);
        assert_eq!(terminal.begins, terminal.ends);
        assert!(terminal.screen().iter().any(|line| line.starts_with("prompt")));
    }
}

#[test]
fn unicode_cluster_width_borders_and_caret_share_geometry() {
    let mock = Mock::new(13, 9);
    let cap = Capabilities { grapheme_clusters: true, color: ColorTier::TrueColor, ..Capabilities::default() };
    let mut session = init(&mock, split_options(), cap, |build| {
        let value = build.signal(String::new());
        textarea().bind_value(value).autofocus().rows(1, 3).width(13).border(1).corner_radius(1).border_color(ColorToken::Outline)
    });
    let mut decoder = InputDecoder::default();
    deliver(&mut session, &mut decoder, "\x1b[200~中👩‍💻e\u{301}abcdef\x1b[201~".as_bytes());
    let terminal = mock.0.borrow();
    assert_eq!(terminal.line(0), "╭───────────╮");
    assert_eq!(terminal.line(1), "│中👩‍💻e\u{301}abcdef│", "screen {:?}, cursor {:?}", terminal.screen(), terminal.cursor);
    assert_eq!(terminal.line(3), "╰───────────╯");
    assert_eq!(terminal.cursor, (1, 2));
    assert_eq!(terminal.shape, 6);
    assert!(terminal.continuation(2, 1) && terminal.continuation(4, 1));
    assert!(!terminal.styled(1, 1).is_empty());
}

#[test]
fn kitty_keys_legacy_paste_focus_interrupt_and_restore() {
    let mock = Mock::new(50, 12);
    let options = split_options();
    let cap = Capabilities { kitty_keyboard: true, grapheme_clusters: true, ..Capabilities::default() };
    let saved = Rc::new(Slot::new(None));
    let slot = saved.clone();
    let mut session = init(&mock, options, cap, move |build| {
        let value = build.signal(String::new());
        slot.set(Some(value));
        let active = build.env().appears_active;
        vstack()
            .child(text(move |read: &mut ReadCx<'_>| if read.get(active) { "active" } else { "inactive" }))
            .child(textarea().bind_value(value).rows(2, 4).fill_width().autofocus())
    });
    let value = saved.get().unwrap();
    let mut decoder = InputDecoder::default();
    deliver(&mut session, &mut decoder, b"\x1b[97;1:1u\x1b[97;1:3u\x1b[13;2u");
    deliver(&mut session, &mut decoder, b"\x1b[200~foo\r\nbar\x1b[20");
    deliver(&mut session, &mut decoder, b"1~");
    assert_eq!(session.app_mut().update(|w| w.get(value)).unwrap(), "a\nfoo\nbar");
    deliver(&mut session, &mut decoder, b"\x1b[D\x1b[122;5u");
    assert_eq!(session.app_mut().update(|w| w.get(value)).unwrap(), "a\n");
    let writes = mock.0.borrow().writes;
    deliver(&mut session, &mut decoder, b"\x1b[O");
    assert!(!session.is_active());
    assert_eq!(mock.0.borrow().writes, writes);
    deliver(&mut session, &mut decoder, b"\x1b[I\x03");
    assert!(!session.is_open());
    close(&session, &mock, options, cap);
    assert!(mock.0.borrow().screen().iter().all(String::is_empty));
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
    assert!(window.tree().nodes().all(|(_, node)| !node.flags.contains(octara_core::tree::NodeFlags::EXITING)));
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
fn simd_equality_matches_scalar_for_all_cell_fields() {
    let base = Cell { grapheme: 0x8000_0067, fg: 0x01ff_4321, bg: 0x0100_00ff, attrs: 0x41, flags: 0x0010 };
    for bit in 0..128 {
        let mut modified = base;
        match bit / 32 {
            0 => modified.grapheme ^= 1 << bit,
            1 => modified.fg ^= 1 << (bit - 32),
            2 => modified.bg ^= 1 << (bit - 64),
            _ if bit < 112 => modified.attrs ^= 1 << (bit - 96),
            _ => modified.flags ^= 1 << (bit - 112),
        }
        assert_eq!(crate::ansi::equal_bits(&base, &modified), base == modified);
    }
    assert!(crate::ansi::equal_bits(&base, &base));
}

#[test]
fn oversized_streaming_block_keeps_only_the_live_tail_visible() {
    let mock = Mock::new(32, 12);
    let options = TuiOptions { screen: ScreenMode::SplitFooter { max_live_rows: 6, exit: Default::default() }, ..split_options() };
    let cap = Capabilities::default();
    let _session = init(&mock, options, cap, |_| text((0..200).map(|i| format!("Streaming line {i:03}")).collect::<Vec<_>>().join("\n")));
    let terminal = mock.0.borrow();
    assert_eq!(terminal.line(0), "Streaming line 194");
    assert_eq!(terminal.line(5), "Streaming line 199");
    assert!(terminal.screen()[6..].iter().all(String::is_empty));
    assert!(terminal.scrollback.is_empty());
}

#[cfg(feature = "inline-images")]
#[test]
fn kitty_image_upload_and_removal_are_inside_frame_writes() {
    #[derive(Clone, Default)]
    struct Trace(Rc<std::cell::RefCell<Vec<Vec<u8>>>>);

    impl FrameWriter for Trace {
        fn write_frame(&mut self, frame: &[u8]) -> std::io::Result<()> {
            assert!(frame.starts_with(b"\x1b[?2026h") && frame.ends_with(b"\x1b[?2026l"));
            self.0.borrow_mut().push(frame.to_owned());
            Ok(())
        }
    }

    let trace = Trace::default();
    let options = TuiOptions { screen: ScreenMode::AlternateScreen, ..split_options() };
    let cap = Capabilities { kitty_graphics: true, ..Capabilities::default() };
    let handle = Rc::new(Slot::new(None));
    let set = handle.clone();
    let mut session = TuiSession::new(options, cap, (32, 12), trace.clone(), move |build| {
        let visible = build.signal(true);
        set.set(Some(visible));
        show(move |read| read.get(visible), |_| image(&Image::rgba(1, 1, vec![255, 0, 0, 255])).width(2).height(1))
    })
    .unwrap();
    let first = trace.0.borrow();
    let frame = String::from_utf8_lossy(&first[0]);
    assert!(frame.contains(",s=1,v=1,m=0;/wAA/w=="));
    assert!(frame.contains(",p=1,c=2,r=1,x=0,y=0,w=1,h=1"));
    drop(first);
    session.app_mut().update(|write| write.set(handle.get().unwrap(), false)).unwrap();
    assert_eq!(trace.0.borrow().len(), 2);
    assert!(String::from_utf8_lossy(&trace.0.borrow()[1]).contains("\x1b_Ga=d,d=I,q=2,i="));
}

#[test]
fn retained_grapheme_survives_adjacent_update_and_history() {
    let mock = Mock::new(24, 8);
    let state = Rc::new(Slot::new(None));
    let save = state.clone();
    let history = Rc::new(std::cell::RefCell::new(None));
    let save_history = history.clone();
    let mut session = init(&mock, split_options(), Capabilities { grapheme_clusters: true, ..Default::default() }, move |build| {
        let value = build.signal(false);
        save.set(Some(value));
        *save_history.borrow_mut() = build.env_key::<octara::tui::TuiScrollbackKey>();
        vstack()
            .child(text(rich().link("👩‍💻", "https://example.test")))
            .child(text(move |read: &mut ReadCx<'_>| if read.get(value) { "new" } else { "old" }))
    });
    session.app_mut().update(|write| write.set(state.get().unwrap(), true)).unwrap();
    assert_eq!(mock.0.borrow().href(0, 0), "https://example.test");
    session.app_mut().update(|write| write.set(state.get().unwrap(), false)).unwrap();
    assert_eq!(mock.0.borrow().href(0, 0), "https://example.test");
    assert!(history.borrow().as_ref().unwrap().commit(text("History")));
    session.app_mut().update(|write| write.set(state.get().unwrap(), true)).unwrap();
    let terminal = mock.0.borrow();
    let row = terminal.screen().iter().position(|line| line == "👩‍💻").unwrap();
    assert_eq!(terminal.href(0, row), "https://example.test");
}

#[test]
fn shorter_reactive_placeholder_refreshes_grapheme_ranges() {
    let mock = Mock::new(24, 8);
    let state = Rc::new(Slot::new(None));
    let save = state.clone();
    let mut session = init(&mock, split_options(), Capabilities::default(), move |build| {
        let short = build.signal(false);
        save.set(Some(short));
        textarea().rows(1, 1).placeholder(move |read: &mut ReadCx<'_>| if read.get(short) { "短" } else { "long placeholder" }).width(18)
    });
    session.app_mut().update(|write| write.set(state.get().unwrap(), true)).unwrap();
    assert!(mock.0.borrow().line(0).contains("短"));
}

#[test]
fn kitty_csi_arrow_release_is_release() {
    let mut decoder = InputDecoder::default();
    let mut events = Vec::new();
    decoder.feed(b"\x1b[1;1:3A", &mut events);
    assert!(matches!(&events[..], [TerminalEvent::Key { phase: KeyPhase::Release, .. }]), "{events:?}");
}

#[test]
fn height_shrink_does_not_promote_uncommitted_live_rows() {
    let mock = Mock::new(24, 12);
    let mut session = init(&mock, split_options(), Capabilities::default(), |build| {
        let sink = build.env_key::<octara::tui::TuiScrollbackKey>().unwrap();
        sink.commit(text("Finalized"));
        text("draft one\ndraft two\ndraft three\ndraft four\ndraft five\ndraft six\ndraft seven\ndraft eight")
    });
    mock.0.borrow_mut().resize(24, 4);
    session.event(TerminalEvent::Resize(24, 4)).unwrap();
    let terminal = mock.0.borrow();
    assert!(terminal.scrollback.iter().all(|line| !line.contains("draft")), "{:?}", terminal.scrollback);
    let all = terminal.all_text();
    assert_eq!(all.iter().filter(|line| line.as_str() == "Finalized").count(), 1);
    assert_eq!(all.iter().filter(|line| line.as_str() == "draft eight").count(), 1);
}

#[test]
fn grid_retains_grapheme_and_link_in_clean_row() {
    use crate::cell::Grid;
    let mut original = Grid::default();
    original.reset(8, 2, 1);
    let url = std::sync::Arc::<str>::from("https://example.test");
    let flags = original.add_link(&url);
    original.draw(0, 0, "👩‍💻", 2, Cell { flags, ..Cell::default() });
    let mut next = Grid::default();
    next.retain_rows(&original, &[2], 2);
    let cell = next.cell(0, 0);
    assert_eq!(next.url(cell), Some(&url), "retained hyperlink vanished");
    assert_eq!(next.graphemes.get(cell.grapheme), Some("👩‍💻"));
    original.retain_rows(&next, &[2], 3);
    assert_eq!(original.url(original.cell(0, 0)), Some(&url));
    assert_eq!(original.graphemes.get(original.cell(0, 0).grapheme), Some("👩‍💻"));
}

#[test]
fn kitty_flags_pop_before_leaving_altscreen() {
    let opts = TuiOptions { screen: ScreenMode::AlternateScreen, ..split_options() };
    let caps = Capabilities { kitty_keyboard: true, ..Default::default() };
    let reset = crate::tty::mode_sequences(opts, caps, false).1;
    let at = |seq: &[u8]| reset.windows(seq.len()).position(|p| p == seq).unwrap();
    assert!(at(b"\x1b[<u") < at(b"\x1b[?1049l"), "quit alt screen before popping its keyboard mode");
}

#[test]
fn grid_resolves_grapheme_after_clean_row_copy() {
    use crate::cell::Grid;
    let mut original = Grid::default();
    original.reset(8, 2, 1);
    original.draw(0, 0, "e\u{301}", 1, Cell::default());
    let mut next = Grid::default();
    next.retain_rows(&original, &[2], 2);
    assert_eq!(next.graphemes.get(next.cell(0, 0).grapheme), Some("e\u{301}"));
}
