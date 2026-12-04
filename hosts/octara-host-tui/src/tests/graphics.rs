use super::*;
use crate::ScreenMode;
use std::cell::RefCell;
use std::io;

#[derive(Clone, Default)]
struct Output {
    frames: Rc<RefCell<Vec<Vec<u8>>>>,
    cleanup: Rc<RefCell<Vec<u8>>>,
    closed: Rc<RefCell<Vec<u8>>>,
    fail: Rc<Slot<bool>>,
}

impl FrameWriter for Output {
    fn write_frame(&mut self, frame: &[u8]) -> io::Result<()> {
        if self.fail.get() {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.frames.borrow_mut().push(frame.to_owned());
        Ok(())
    }

    fn graphics_cleanup(&mut self, commands: &[u8]) {
        *self.cleanup.borrow_mut() = commands.to_owned();
    }

    fn close(&mut self, bytes: &[u8]) {
        *self.closed.borrow_mut() = bytes.to_owned();
    }
}

impl Output {
    fn frame(&self, index: usize) -> String {
        String::from_utf8_lossy(&self.frames.borrow()[index]).into_owned()
    }

    fn current(&self) -> String {
        self.frame(self.frames.borrow().len() - 1)
    }
}

fn options() -> TuiOptions {
    TuiOptions { screen: ScreenMode::AlternateScreen, ..Default::default() }
}

fn capabilities() -> Capabilities {
    Capabilities { kitty_graphics: true, ..Default::default() }
}

fn pixel_id(command: &str) -> &str {
    command.split("i=").nth(1).unwrap().split([',', ';', '\x1b']).next().unwrap()
}

#[test]
fn large_upload_is_bounded_and_relocation_updates_only_the_placement() {
    let output = Output::default();
    let offset = Rc::new(Slot::new(None));
    let save = offset.clone();
    let mut session = TuiSession::new(options(), capabilities(), (24, 8), output.clone(), move |build| {
        let offset = build.signal(0_i32);
        save.set(Some(offset));
        hstack()
            .child(hstack().style_with(move |read, style| style.width(read.get(offset))))
            .child(image(&Image::rgba(128, 128, vec![255; 128 * 128 * 4])).width(6).height(3).fixed())
    })
    .unwrap();
    let first = output.frame(0);
    assert!(first.contains("a=t,"));
    assert!(!first.contains("a=p,"));
    assert!(first.len() < 70 * 1024);
    let id = pixel_id(&first).to_owned();
    while session.pending_output() {
        session.flush_history().unwrap();
        session.app_mut().runtime_mut().settle().unwrap();
    }
    assert_eq!(output.frames.borrow().len(), 2);
    assert!(output.current().contains(&format!("a=p,q=2,C=1,i={id},")));
    session.app_mut().update(|write| write.set(offset.get().unwrap(), 4)).unwrap();
    let relocated = output.current();
    assert!(relocated.contains(&format!("a=p,q=2,C=1,i={id},")));
    assert!(!relocated.contains("a=t,"));
    drop(session);
    assert!(String::from_utf8_lossy(&output.closed.borrow()).contains(&format!("d=I,q=2,i={id}")));
}

#[test]
fn clip_and_overlay_limit_image_source_regions() {
    let output = Output::default();
    let mut session = TuiSession::new(options(), capabilities(), (24, 8), output.clone(), |_| {
        zstack()
            .child(
                hstack()
                    .width(4)
                    .height(3)
                    .overflow_x(Overflow::Hidden)
                    .child(image(&Image::rgba(60, 30, vec![255; 60 * 30 * 4])).width(6).height(3).fixed()),
            )
            .child(hstack().width(2).height(3).background(Color::BLACK).z_index(1))
    })
    .unwrap();
    let frame = output.frame(0);
    assert!(frame.contains(",c=2,r=3,x=20,y=0,w=20,h=30"), "{frame:?}");
    output.fail.set(true);
    session.event(TerminalEvent::Resize(28, 8)).unwrap();
    assert_eq!(session.take_output_error().unwrap().kind(), io::ErrorKind::BrokenPipe);
    assert!(String::from_utf8_lossy(&output.cleanup.borrow()).contains("d=I,q=2,i="));
}
