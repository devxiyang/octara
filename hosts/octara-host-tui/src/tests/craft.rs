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
    let markers = [r"\u001b]133;A", r"\u001b]133;B", "prompt", r"\u001b]133;C", "answer", r"\u001b]133;D"];
    assert!(markers.iter().all(|marker| cast.matches(marker).count() == 1), "{cast}");
    assert!(markers.windows(2).all(|pair| cast.find(pair[0]) < cast.find(pair[1])));
}

#[test]
fn retained_hit_grid_distinguishes_pointer_shapes() {
    use octara::tui::TuiPointer;
    let mock = Mock::new(30, 8);
    let term = init(&mock, TuiOptions::default(), Capabilities::default(), |_| {
        hstack()
            .fill_width()
            .child(textarea().width(8).rows(2, 2))
            .child(text("│").width(1).cursor(CursorStyle::ResizeLeftRight))
            .child(text("Action").width(8).semantic_role(SemanticRole::Button).focusable())
    });
    assert_eq!(term.pointer_shape(3, 0), TuiPointer::Text);
    let row = mock.0.borrow().line(0);
    let divider = row.chars().position(|ch| ch == '│').expect("visible divider");
    let button = row.split_once("Action").expect("visible action").0.chars().count();
    assert_eq!(term.pointer_shape(divider, 0), TuiPointer::HorizontalResize);
    assert_eq!(term.pointer_shape(button, 0), TuiPointer::Link);
    assert_eq!(term.pointer_shape(27, 5), TuiPointer::Default);
}

#[test]
fn shadow_keeps_text_and_clears_when_the_overlay_closes() {
    let slot = Rc::new(Slot::new(None));
    let capture = slot.clone();
    let mut run = TestHarness::new(
        TuiOptions { reduce_motion: true, ..TuiOptions::default() },
        Capabilities { color: crate::ColorTier::TrueColor, ..Capabilities::default() },
        (24, 8),
        move |build| {
            let show_shadow = build.signal(false);
            capture.set(Some(show_shadow));
            vstack()
                .fill()
                .position(Position::Relative)
                .child(
                    text("abcdefghijklmnopqrst\nabcdefghijklmnopqrst\nabcdefghijklmnopqrst\nabcdefghijklmnopqrst")
                        .foreground(Color::WHITE)
                        .background(Color::new([0.45, 0.45, 0.45, 1.0])),
                )
                .child(show(
                    move |read| read.get(show_shadow),
                    |_| vstack().absolute().left(2).top(1).width(5).height(2).background(Color::new([0.2, 0.2, 0.2, 1.0])).cell_shadow(),
                ))
        },
    )
    .unwrap();
    let previous = run.snapshot().unwrap();
    let original = previous.cell(7, 3).unwrap();
    let signal = slot.get().unwrap();
    run.session_mut().app_mut().update(|write| write.set(signal, true)).unwrap();
    let open = run.snapshot().unwrap();
    let shaded = open.cell(7, 3).unwrap();
    assert_eq!(shaded.grapheme, original.grapheme);
    assert_ne!(shaded.background, original.background);
    assert_eq!(open.cell(8, 3), previous.cell(8, 3));
    run.session_mut().app_mut().update(|write| write.set(signal, false)).unwrap();
    assert_eq!(run.snapshot().unwrap().cell(7, 3), Some(original));
}

#[test]
fn alternating_grids_keep_plain_rows_and_remap_decorations() {
    use crate::cell::{Cell, Grid};
    let mut front = Grid::default();
    front.reset(4, 2, 1);
    front.draw(0, 0, "A", 1, Cell::default());
    let color = front.add_underline_color(0x01_01_02_03);
    front.draw(0, 1, "👩‍💻", 2, Cell { attrs: color, ..Cell::default() });
    let mut back = Grid::default();
    back.retain_rows(&front, &[1], 2);
    back.draw(0, 0, "B", 1, Cell::default());
    front.retain_rows(&back, &[0], 3);
    assert_eq!(front.cell(0, 0).grapheme, u32::from('B'));
    back.retain_rows(&front, &[0], 4);
    assert_eq!(back.cell(0, 0).grapheme, u32::from('B'));
    let decorated = back.cell(0, 1);
    assert_eq!(back.graphemes.get(decorated.grapheme), Some("👩‍💻"));
    assert_eq!(back.underline_color(decorated), Some(0x01_01_02_03));
}

#[test]
fn pixel_media_sources_use_terminal_image_tiers() {
    let options = TuiOptions::default();
    let build = |_: &mut BuildCx<'_>| image_source(ImageSource::Pixels(Image::rgba(2, 2, [255, 0, 0, 255].repeat(4)))).width(2).height(1);
    let term = TestHarness::new(options, Capabilities::default(), (8, 4), build).unwrap();
    assert!(term.snapshot().unwrap().plain_text().contains('▀'));
    #[cfg(feature = "inline-images")]
    {
        let caps = Capabilities { kitty_graphics: true, ..Capabilities::default() };
        let term = TestHarness::new(options, caps, (8, 4), build).unwrap();
        assert!(term.cast().contains("Ga=t"));
        assert!(term.cast().contains("Ga=p"));
    }
}
