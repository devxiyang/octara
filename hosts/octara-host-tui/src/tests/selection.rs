use super::*;
use octara::tui::{ClipboardOutcome, TuiClipboardKey};
use std::time::Duration;

fn copied(mock: &Mock, expected: &str) {
    let mut encoded = Vec::new();
    crate::encoding::encode(expected.as_bytes(), &mut encoded);
    let terminal = mock.0.borrow();
    let command = terminal.controls.last().expect("OSC 52 write");
    assert!(command.windows(encoded.len()).any(|part| part == encoded), "{command:?}");
}

#[test]
fn drag_copies_logical_cjk_and_wrapped_text_without_chrome() {
    let mock = Mock::new(14, 8);
    let mut session = init(&mock, TuiOptions::default(), Capabilities::default(), |_| {
        vstack()
            .width(6)
            .selectable(true)
            .child(text("甲乙丙丁 戊").width(6).test_id("wrapped"))
            .child(text(" GUTTER").selectable(false))
            .child(text("end").test_id("last"))
    });
    let mut decoder = InputDecoder::default();
    let end_row = mock.0.borrow().screen().iter().position(|line| line.contains("end")).unwrap() + 1;
    assert!(end_row > 3);
    deliver(&mut session, &mut decoder, b"\x1b[<0;1;1M");
    deliver(&mut session, &mut decoder, format!("\x1b[<32;5;{end_row}M\x1b[<0;5;{end_row}m").as_bytes());
    copied(&mock, "甲乙丙丁 戊\nend");
    assert!(mock.0.borrow().styled(0, 0).contains(";7"));
    let controls = mock.0.borrow().controls.len();
    deliver(&mut session, &mut decoder, b"\x03");
    assert!(session.is_open());
    assert_eq!(mock.0.borrow().controls.len(), controls + 1);
    deliver(&mut session, &mut decoder, b"\x1b[27u\x03");
    assert!(!session.is_open());
}

#[test]
fn multiple_clicks_copy_words_and_logical_lines_and_shift_drag_passes_through() {
    let mock = Mock::new(18, 5);
    let mut session = init(&mock, TuiOptions::default(), Capabilities::default(), |_| text("alpha beta\nsecond line").selectable(true));
    let mut decoder = InputDecoder::default();
    for time in [100, 200] {
        session.app_mut().runtime_mut().advance_host_to(Duration::from_millis(time)).unwrap();
        deliver(&mut session, &mut decoder, b"\x1b[<0;8;1M\x1b[<0;8;1m");
    }
    copied(&mock, "beta");
    session.app_mut().runtime_mut().advance_host_to(Duration::from_millis(300)).unwrap();
    deliver(&mut session, &mut decoder, b"\x1b[<0;8;1M\x1b[<0;8;1m");
    copied(&mock, "alpha beta");
    let count = mock.0.borrow().controls.len();
    deliver(&mut session, &mut decoder, b"\x1b[<4;1;1M\x1b[<36;8;2M\x1b[<4;8;2m");
    assert_eq!(mock.0.borrow().controls.len(), count);
}

#[test]
fn injected_clipboard_reports_delivery_separately_from_confirmation() {
    let mock = Mock::new(12, 4);
    let sink = Rc::new(std::cell::RefCell::new(None));
    let save = sink.clone();
    let _session = init(&mock, TuiOptions::default(), Capabilities::default(), move |build| {
        *save.borrow_mut() = build.env_key::<TuiClipboardKey>();
        text("clipboard")
    });
    let sink = sink.borrow();
    let sink = sink.as_ref().unwrap();
    assert_eq!(sink.copy("短"), ClipboardOutcome::SentOsc52);
    copied(&mock, "短");
    assert_eq!(sink.copy(&"x".repeat(1024 * 1024 + 1)), ClipboardOutcome::Unsupported);
    assert_eq!(mock.0.borrow().controls.len(), 1);
}
