use super::*;
use crate::testing::TestHarness;
use octara::tui::{CellUnderline, TuiCaret, TuiPaletteKey, TuiScrollbackKey, UnderlineStyle};

#[test]
fn appearance_updates_window_environment_and_decodes_a_split_palette_reply() {
    let mut term = TestHarness::new(TuiOptions::default(), Capabilities::default(), (32, 8), |build| {
        let palette = build.env_key::<TuiPaletteKey>().unwrap();
        let scheme = build.env().color_scheme;
        text(move |read: &mut ReadCx<'_>| format!("{:?} {}", read.get(scheme), read.get(palette).background.is_some()))
    })
    .unwrap();
    assert!(term.cast().contains("Dark false"));
    term.input(b"\x1b[?997;2n\x1b]11;rgb:ffff/ffff/ffff\x1b").unwrap();
    assert!(term.cast().contains("Light"));
    term.input(b"\\").unwrap();
    assert!(term.cast().contains("true"));
}

#[test]
fn hardware_caret_reacts_to_editor_mode() {
    let mock = Mock::new(30, 8);
    let save = Rc::new(Slot::new(None));
    let state = save.clone();
    let mut term = init(&mock, TuiOptions::default(), Capabilities::default(), move |build| {
        let mode = build.signal(TuiCaret::Bar);
        state.set(Some(mode));
        textarea().autofocus().cell_caret_with(move |read| read.get(mode))
    });
    assert_eq!(mock.0.borrow().shape, 6);
    term.app_mut().update(|write| write.set(save.get().unwrap(), TuiCaret::Block)).unwrap();
    assert_eq!(mock.0.borrow().shape, 2);
    term.app_mut().update(|write| write.set(save.get().unwrap(), TuiCaret::Hidden)).unwrap();
    assert!(!mock.0.borrow().visible);
}

#[test]
fn underline_styles_emit_truecolor_or_legacy_sgr() {
    for modern in [false, true] {
        let term = TestHarness::new(
            TuiOptions::default(),
            Capabilities { color: crate::ColorTier::TrueColor, styled_underlines: modern, ..Capabilities::default() },
            (32, 8),
            |_| {
                vstack().children(
                    [UnderlineStyle::Straight, UnderlineStyle::Curly, UnderlineStyle::Dotted, UnderlineStyle::Dashed]
                        .map(|style| text("diagnostic").cell_underline(CellUnderline { style, color: Some(Color::WHITE.into()) })),
                )
            },
        )
        .unwrap();
        let cast = term.cast();
        for sequence in [";4:1m", ";4:3m", ";4:4m", ";4:5m", "[58;2;255;255;255m"] {
            assert_eq!(cast.contains(sequence), modern, "{sequence}: {cast}");
        }
        assert_eq!(cast.contains("[0;4m"), !modern);
    }
}

#[test]
fn scrollback_markers_bracket_a_finalized_turn_once() {
    let save = Rc::new(std::cell::RefCell::new(None));
    let scrollback = save.clone();
    let mut term = TestHarness::new(split_options(), Capabilities::default(), (30, 8), move |build| {
        *scrollback.borrow_mut() = build.env_key::<TuiScrollbackKey>();
        text("live")
    })
    .unwrap();
    let sink = save.borrow().clone().unwrap();
    assert!(sink.begin_turn("prompt".into()));
    assert!(sink.commit_paragraph("answer".into()));
    term.event(TerminalEvent::Focus(true)).unwrap();
    assert!(sink.end_turn());
    term.event(TerminalEvent::Focus(true)).unwrap();
    term.resize(25, 6).unwrap();
    let cast = term.cast();
    let markers = ["133;A", "133;B", "prompt", "133;C", "answer", "133;D"];
    assert!(markers.iter().all(|marker| cast.matches(marker).count() == 1), "{cast}");
    assert!(markers.windows(2).all(|pair| cast.find(pair[0]) < cast.find(pair[1])));
}
