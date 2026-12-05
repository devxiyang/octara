use super::*;
use octara::tui::{BorderStyle, BorderTitle, CellEffectHint, FrameBuffer, FrameCell, TitleAlignment};
use octara_core::model::theme::{Color, rgb};
use std::time::Duration;

#[test]
fn alternate_cell_defaults_and_main_screen_reserves_only_its_rows() {
    let defaults = TuiOptions::default();
    assert_eq!(defaults.screen, ScreenMode::AlternateScreen);
    assert_eq!(defaults.units, UnitScale::Cell);

    let mock = Mock::new(16, 6);
    mock.0.borrow_mut().apply(b"above\x1b[2;1H\x1b[5;1Hbelow\x1b[2;1H");
    let options = TuiOptions { screen: ScreenMode::MainScreen { height: 2 }, ..defaults };
    let session = TuiSession::start(options, Capabilities::default(), (16, 6), Some(1), mock.clone(), |_| text("reserved")).unwrap();
    assert_eq!(mock.0.borrow().line(0), "above");
    assert_eq!(mock.0.borrow().line(1), "reserved");
    assert_eq!(mock.0.borrow().line(4), "below");
    close(&session, &mock, options, Capabilities::default());
    assert_eq!(mock.0.borrow().line(1), "");
    assert_eq!(mock.0.borrow().line(4), "below");
    assert!(mock.0.borrow().scrollback.is_empty());
}

#[test]
fn translucent_scrim_preserves_glyph_and_modulates_both_colors() {
    let mock = Mock::new(12, 5);
    let _session = init(&mock, TuiOptions::default(), Capabilities { color: ColorTier::TrueColor, ..Default::default() }, |_| {
        zstack()
            .width(8)
            .height(3)
            .child(text("colors").width(8).foreground(rgb(0xff0000)).background(rgb(0x0000ff)))
            .child(vstack().width(8).height(1).background(Color::new([0.0, 0.0, 0.0, 0.5])))
    });
    let terminal = mock.0.borrow();
    assert_eq!(terminal.line(0), "colors");
    let style = terminal.styled(0, 0);
    assert!(style.contains("38;2;128;0;0"), "{style}");
    assert!(style.contains("48;2;0;0;128"), "{style}");
}

#[test]
fn raster_hit_coverage_respects_stacking_and_clipping() {
    let mock = Mock::new(16, 5);
    let selected = Rc::new(Slot::new(0));
    let save = selected.clone();
    let mut session = init(&mock, TuiOptions::default(), Capabilities::default(), move |_| {
        let base = save.clone();
        zstack().width(10).height(3).child(text("underneath").width(10).height(2).on_tap(move |_| base.set(1))).child(
            vstack()
                .width(3)
                .height(2)
                .overflow_x(Overflow::Hidden)
                .child(text("OVERFLOW").width(8).height(1).on_tap(move |_| save.set(2))),
        )
    });
    let mut decoder = InputDecoder::default();
    deliver(&mut session, &mut decoder, b"\x1b[<0;2;1M\x1b[<0;2;1m");
    assert_eq!(selected.get(), 2);
    deliver(&mut session, &mut decoder, b"\x1b[<0;5;1M\x1b[<0;5;1m");
    assert_eq!(selected.get(), 1);
}

#[test]
fn cell_borders_titles_and_half_blocks_are_visible() {
    let mock = Mock::new(20, 8);
    let _session = init(&mock, TuiOptions::default(), Capabilities::default(), |_| {
        let mut cells = FrameBuffer::new(1, 1);
        cells.set(0, 0, FrameCell::half_blocks(rgb(0xffffff), rgb(0x000000)));
        vstack()
            .child(
                vstack()
                    .width(12)
                    .height(3)
                    .cell_border(BorderStyle::Rounded)
                    .border_title(BorderTitle { text: "短".into(), alignment: TitleAlignment::Center }),
            )
            .child(hstack().width(12).height(1).cell_border(BorderStyle::LeftBar).padding_start(2).frame_buffer(cells))
    });
    let terminal = mock.0.borrow();
    assert!(terminal.line(0).starts_with('╭'));
    assert!(terminal.line(0).contains(" 短 "));
    assert!(terminal.line(3).starts_with("▎ ▀"));
}

#[test]
fn fade_uses_a_bounded_clock_and_stops_when_unfocused() {
    let mock = Mock::new(12, 4);
    let mut session =
        init(&mock, TuiOptions::default(), Capabilities::default(), |_| text("overlay").width(8).cell_effect(CellEffectHint::FadeOverlay));
    assert_eq!(mock.0.borrow().line(0), "");
    let first = session.app().runtime().next_deadline().unwrap();
    assert!(first <= Duration::from_millis(17));
    session.app_mut().runtime_mut().advance_host_to(Duration::from_millis(120)).unwrap();
    assert_eq!(mock.0.borrow().line(0), "overlay");
    assert!(session.app().runtime().next_deadline().is_none());
}

#[test]
fn hairline_border_reserves_and_paints_one_terminal_cell() {
    let mock = Mock::new(12, 6);
    let options = TuiOptions::default();
    let mut session = init(&mock, options, Capabilities::default(), |_| vstack().width(6).height(3).border(hairline()).child(text("test")));
    let window = session.window();
    for scale in [1.0, 2.0, 3.0] {
        let viewport = octara::model::geometry::WindowViewport { scale, ..options.window(12, 6) };
        session.app_mut().dispatch(window, octara::Input::Host(octara::HostReply::ViewportChanged(viewport))).unwrap();
        let terminal = mock.0.borrow();
        assert_eq!(terminal.line(0), "┌────┐");
        assert_eq!(terminal.line(1), "│test│");
        assert_eq!(terminal.line(2), "└────┘");
    }
}
