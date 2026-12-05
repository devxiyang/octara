use super::*;

#[test]
fn cooked_work_returns_a_value_and_forces_the_frame_to_be_painted_again() {
    #[derive(Clone)]
    struct Transport(Mock);
    impl FrameWriter for Transport {
        fn write_frame(&mut self, bytes: &[u8]) -> std::io::Result<()> {
            self.0.write_frame(bytes)
        }

        fn suspend(&mut self, _: &[u8], work: &mut dyn FnMut()) -> std::io::Result<Option<(u16, u16)>> {
            self.0.0.borrow_mut().apply(b"\x1b[?1049l\x1b[2J");
            work();
            self.0.0.borrow_mut().apply(b"\x1b[?1049h");
            Ok(Some((20, 8)))
        }
    }
    let mock = Mock::new(20, 8);
    mock.0.borrow_mut().apply(b"\x1b[?1049h");
    let mut session =
        TuiSession::new(TuiOptions::default(), Capabilities::default(), (20, 8), Transport(mock.clone()), |_| text("ready")).unwrap();
    let value = session
        .suspend_for(|| {
            assert!(!mock.0.borrow().alternate);
            42
        })
        .unwrap();
    assert_eq!(value, 42);
    assert_eq!(mock.0.borrow().line(0), "ready");
    assert_eq!(mock.0.borrow().writes, 2);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = session.suspend_for(|| panic!("foreground operation failed"));
    }));
    assert!(result.is_err());
    assert_eq!(mock.0.borrow().line(0), "ready");
    assert_eq!(mock.0.borrow().writes, 3);
}

#[test]
fn images_fall_back_to_two_ansi_color_samples_per_cell() {
    let mock = Mock::new(20, 8);
    let cap = Capabilities { color: ColorTier::TrueColor, ..Default::default() };
    let _session =
        init(&mock, TuiOptions::default(), cap, |_| image(&Image::rgba(1, 2, [255, 0, 0, 255, 0, 0, 255, 255].as_slice())).size(1));
    let terminal = mock.0.borrow();
    assert_eq!(terminal.line(0), "▀");
    assert!(terminal.styled(0, 0).contains("38;2;255;0;0"));
    assert!(terminal.styled(0, 0).contains("48;2;0;0;255"));
}
