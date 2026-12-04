use super::*;

#[test]
fn oversized_input_is_consumed_without_dispatching_a_partial_edit() {
    let mut decoder = InputDecoder::default();
    let mut events = Vec::new();
    decoder.feed(b"\x1b[200~", &mut events);
    let full = vec![b'a'; 1024 * 1024];
    decoder.feed(&full, &mut events);
    decoder.feed(b"a\x1b[20", &mut events);
    decoder.feed(b"1~b", &mut events);
    assert!(matches!(&events[..], [TerminalEvent::Key { event: KeyEvent { key: Key::Char('b'), .. }, .. }]));
    events.clear();
    let mut osc = b"\x1b]52;c;".to_vec();
    osc.extend_from_slice(&full);
    osc.push(7);
    decoder.feed(&osc, &mut events);
    assert!(events.is_empty());
    osc.pop();
    decoder.feed(&osc, &mut events);
    decoder.feed(b"quit\x1b\\c", &mut events);
    assert!(matches!(&events[..], [TerminalEvent::Key { event: KeyEvent { key: Key::Char('c'), .. }, .. }]));
}

#[test]
fn modified_f3_does_not_change_the_anchor() {
    let mut decoder = InputDecoder::default();
    let mut events = Vec::new();
    decoder.feed(b"\x1b[1;2R", &mut events);
    assert!(matches!(&events[..], [TerminalEvent::Key { event: KeyEvent { key: Key::F(3), modifiers: Modifiers::SHIFT, .. }, .. }]));
    events.clear();
    assert!(decoder.request_cursor());
    decoder.feed(b"\x1b[4;12R\x1b[5;10R", &mut events);
    assert!(matches!(&events[..], [TerminalEvent::CursorPosition { row: 3, col: 11 }]));
}

#[test]
fn unfocused_updates_coalesce_while_history_can_still_be_committed() {
    let mock = Mock::new(24, 8);
    let state = Rc::new(Slot::new(None));
    let save = state.clone();
    let history = Rc::new(std::cell::RefCell::new(None));
    let save_history = history.clone();
    let mut session = init(&mock, TuiOptions::default(), Capabilities::default(), move |build| {
        let state = build.signal(0);
        save.set(Some(state));
        *save_history.borrow_mut() = build.env_key::<ScrollbackKey>().flatten();
        text(move |read: &mut ReadCx<'_>| format!("Draft {}", read.get(state)))
    });
    session.event(TerminalEvent::Focus(false)).unwrap();
    let before = mock.0.borrow().writes;
    for n in 1..=4 {
        session.app_mut().update(|write| write.set(state.get().unwrap(), n)).unwrap();
    }
    assert_eq!(mock.0.borrow().writes, before);
    assert!(history.borrow().as_ref().unwrap().commit(text("Finalized")));
    session.event(TerminalEvent::Focus(false)).unwrap();
    session.app_mut().runtime_mut().settle().unwrap();
    assert_eq!(mock.0.borrow().writes, before + 1);
    assert!(!mock.0.borrow().screen().iter().any(|line| line.contains("Draft")));
    session.event(TerminalEvent::Focus(true)).unwrap();
    let terminal = mock.0.borrow();
    assert_eq!(terminal.writes, before + 2);
    assert_eq!(terminal.all_text().iter().filter(|line| line.as_str() == "Finalized").count(), 1);
    assert!(terminal.screen().contains(&"Draft 4".to_owned()));
}

#[test]
fn history_queue_and_frame_bands_have_separate_limits() {
    let mock = Mock::new(24, 8);
    let history = Rc::new(std::cell::RefCell::new(None));
    let save = history.clone();
    let mut session = init(&mock, TuiOptions::default(), Capabilities::default(), move |build| {
        *save.borrow_mut() = build.env_key::<ScrollbackKey>().flatten();
        text("Live")
    });
    let sink = history.borrow().clone().unwrap();
    assert!(sink.commit(text((0..520).map(|n| format!("History {n:03}\n")).collect::<String>())));
    let old = mock.0.borrow().writes;
    for _ in 0..3 {
        session.flush_history().unwrap();
        session.app_mut().runtime_mut().settle().unwrap();
    }
    assert_eq!(mock.0.borrow().writes, old + 3);
    let lines = mock.0.borrow().all_text();
    assert_eq!(lines.iter().filter(|line| line.starts_with("History ")).count(), 520);
    for _ in 0..512 {
        assert!(sink.commit(text("Queued")));
    }
    assert!(!sink.commit(text("Too much")));
}

#[test]
fn centered_multiline_caret_and_pointer_share_cell_origins() {
    use octara_core::runtime::HostEngine;
    let mock = Mock::new(16, 8);
    let mut session = init(&mock, TuiOptions::default(), Capabilities::default(), |build| {
        let source = build.signal(String::new());
        textarea().bind_value(source).rows(2, 3).width(10).text_align(TextAlign::Center).autofocus()
    });
    deliver(&mut session, &mut InputDecoder::default(), "\x1b[200~中\na\x1b[201~".as_bytes());
    let window = session.app().runtime().window(session.window()).unwrap();
    let tree = window.tree();
    let engine = window.host_engine::<TuiHostEngine>().unwrap();
    let focus = tree.focus().unwrap();
    let geom = engine.text_geometry(tree, focus).unwrap();
    assert_eq!(geom.lines[0].fragments[0].rect.x, 4.0);
    assert_eq!(mock.0.borrow().cursor, (5, 1));
    assert_eq!(engine.text_pointer_hit(tree, focus, Point::new(4.25, 0.25)), Some((0, 0)));
    assert_eq!(engine.text_pointer_hit(tree, focus, Point::new(5.25, 0.25)), Some((3, 0)));
}

#[test]
fn single_line_scroll_shares_paint_caret_and_pointer_offsets() {
    use octara_core::runtime::HostEngine;
    let mock = Mock::new(16, 8);
    let mut session = init(&mock, TuiOptions::default(), Capabilities::default(), |build| {
        let source = build.signal(String::new());
        input().bind_value(source).width(5).autofocus()
    });
    deliver(&mut session, &mut InputDecoder::default(), b"abcdef");
    let window = session.app().runtime().window(session.window()).unwrap();
    let tree = window.tree();
    let engine = window.host_engine::<TuiHostEngine>().unwrap();
    let focus = tree.focus().unwrap();
    assert_eq!(mock.0.borrow().line(0), "cdef");
    assert_eq!(mock.0.borrow().cursor, (4, 0));
    assert_eq!(engine.text_pointer_hit(tree, focus, Point::new(0.25, 0.25)), Some((2, 2)));
}

#[test]
fn cjk_wrap_and_completion_render_only_the_visible_token() {
    use octara_core::runtime::HostEngine;
    let mock = Mock::new(85, 16);
    let mut session = init(&mock, TuiOptions::default(), Capabilities::default(), |build| {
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
fn sgr_link_press_selects_the_visible_link_geometry() {
    let mock = Mock::new(30, 8);
    let seen = Rc::new(Slot::new(false));
    let clicked = seen.clone();
    let mut session =
        init(&mock, TuiOptions { viewport: TuiViewport::AltScreen, ..TuiOptions::default() }, Capabilities::default(), move |_| {
            text(rich().text("Before ").link("中文", "https://example.test").text(" after")).on_link(move |_, event| {
                if event.kind == LinkEventKind::Press {
                    assert_eq!(event.href.as_ref(), "https://example.test");
                    assert_eq!(event.rect.x, 7.0);
                    assert_eq!(event.rect.w, 4.0);
                    clicked.set(true);
                }
                true
            })
        });
    deliver(&mut session, &mut InputDecoder::default(), b"\x1b[<0;9;1M\x1b[<0;9;1m");
    assert!(seen.get());
}

#[test]
fn monochrome_toggle_keeps_a_keyboard_focus_attribute() {
    let mock = Mock::new(30, 8);
    let mut session = init(&mock, TuiOptions::default(), Capabilities { color: ColorTier::NoColor, ..Default::default() }, |build| {
        let checked = build.signal(true);
        vstack().child(octara_kit::checkbox(checked.into()).label("Send"))
    });
    deliver(&mut session, &mut InputDecoder::default(), b"\t");
    let terminal = mock.0.borrow();
    assert!(terminal.screen().iter().any(|line| line.contains("[✓]")), "{:?}", terminal.screen());
    assert!(terminal.styled(0, 0).contains('7'), "{:?}", terminal.screen());
}

#[test]
fn parsed_history_matches_offscreen_text_rows() {
    let render = |parsed| {
        let mock = Mock::new(13, 8);
        let _session = init(&mock, TuiOptions::default(), Capabilities { grapheme_clusters: true, ..Default::default() }, move |build| {
            let sink = build.env_key::<ScrollbackKey>().flatten().unwrap();
            let paragraph = rich()
                .span("Strong ", Span { weight: Some(700), ..Default::default() })
                .link("中👩‍💻", "https://example.test")
                .text(" wrapped words");
            if parsed {
                assert!(sink.commit_paragraph(paragraph));
            } else {
                assert!(sink.commit(text(paragraph).fill_width()));
            }
            text("Live")
        });
        let terminal = mock.0.borrow();
        let hrefs = (0..terminal.rows)
            .map(|row| (0..terminal.cols).map(|col| terminal.href(col, row).to_owned()).collect::<Vec<_>>())
            .collect::<Vec<_>>();
        (terminal.all_text(), hrefs)
    };
    assert_eq!(render(true), render(false));
}

#[test]
fn pending_history_preserves_text_when_the_terminal_narrows() {
    for parsed in [false, true] {
        let mock = Mock::new(24, 8);
        let mut session = init(&mock, TuiOptions::default(), Capabilities::default(), move |build| {
            let sink = build.env_key::<ScrollbackKey>().flatten().unwrap();
            let source = (0..300).map(|n| format!("Line{n:03}-abcdefghijkl\n")).collect::<String>();
            let queued = if parsed { sink.commit_paragraph(Rich::from(source)) } else { sink.commit(text(source)) };
            assert!(queued);
            text("Live")
        });
        mock.0.borrow_mut().resize(8, 8);
        session.event(TerminalEvent::Resize(8, 8)).unwrap();
        let terminal = mock.0.borrow();
        let content = terminal.all_text().concat();
        assert_eq!(content.matches("Line299-abcdefghijkl").count(), 1, "parsed={parsed}");
        assert_eq!(content.matches("Live").count(), 1);
    }
}
