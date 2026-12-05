//! Driver-free TUI tests, frame assertions, and recording.

mod export;
mod snapshot;

pub use export::{AsciinemaRecorder, SvgExporter};
pub use snapshot::{ScreenSnapshot, SnapshotCell};

use crate::{Capabilities, FrameWriter, InputDecoder, MouseEvent, TerminalEvent, TuiHostEngine, TuiOptions, TuiSession};
use octara::{AppError, BuildCx, Button, IntoView, Modifiers};
use std::{cell::RefCell, io, rc::Rc, time::Duration};

#[derive(Clone)]
struct Writer(Rc<RefCell<Recording>>);

struct Recording {
    clock: Duration,
    cast: AsciinemaRecorder,
    writes: usize,
}

impl FrameWriter for Writer {
    fn write_frame(&mut self, frame: &[u8]) -> io::Result<()> {
        let mut record = self.0.borrow_mut();
        let time = record.clock;
        record.cast.output(time, &String::from_utf8_lossy(frame));
        record.writes += 1;
        Ok(())
    }

    fn write_control(&mut self, command: &[u8]) -> io::Result<bool> {
        let mut record = self.0.borrow_mut();
        let time = record.clock;
        record.cast.output(time, &String::from_utf8_lossy(command));
        Ok(true)
    }
}

/// A terminal session with deterministic input, clock, and output.
pub struct TestHarness {
    session: TuiSession,
    decoder: InputDecoder,
    recording: Rc<RefCell<Recording>>,
}

impl TestHarness {
    pub fn new<V: IntoView>(
        options: TuiOptions,
        capabilities: Capabilities,
        size: (u16, u16),
        build: impl FnOnce(&mut BuildCx<'_>) -> V + 'static,
    ) -> Result<Self, AppError> {
        let recording = Rc::new(RefCell::new(Recording { clock: Duration::ZERO, cast: AsciinemaRecorder::new(size.0, size.1), writes: 0 }));
        let session = TuiSession::new(options, capabilities, size, Writer(recording.clone()), build)?;
        Ok(Self { session, decoder: InputDecoder::default(), recording })
    }

    pub fn session(&self) -> &TuiSession {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut TuiSession {
        &mut self.session
    }

    pub fn snapshot(&self) -> Option<ScreenSnapshot> {
        let window = self.session.app().runtime().window(self.session.window())?;
        Some(window.host_engine::<TuiHostEngine>()?.snapshot())
    }

    pub fn cast(&self) -> String {
        self.recording.borrow().cast.as_str().to_owned()
    }

    pub fn writes(&self) -> usize {
        self.recording.borrow().writes
    }

    pub fn event(&mut self, event: TerminalEvent) -> Result<(), AppError> {
        self.session.event(event)?;
        self.session.app_mut().runtime_mut().settle()?;
        Ok(())
    }

    /// Feeds terminal bytes. Incomplete escapes remain buffered.
    pub fn input(&mut self, bytes: &[u8]) -> Result<(), AppError> {
        let mut events = Vec::new();
        self.decoder.feed(bytes, &mut events);
        for event in events {
            self.event(event)?;
        }
        Ok(())
    }

    pub fn expire_escape(&mut self) -> Result<(), AppError> {
        let mut events = Vec::new();
        self.decoder.expire_escape(&mut events);
        for event in events {
            self.event(event)?;
        }
        Ok(())
    }

    pub fn paste(&mut self, text: &str) -> Result<(), AppError> {
        self.input(b"\x1b[200~")?;
        self.input(text.as_bytes())?;
        self.input(b"\x1b[201~")
    }

    pub fn mouse(&mut self, col: usize, row: usize, kind: MouseEvent, modifiers: Modifiers) -> Result<(), AppError> {
        self.event(TerminalEvent::Mouse { col, row, kind, modifiers })
    }

    pub fn click(&mut self, col: usize, row: usize) -> Result<(), AppError> {
        self.mouse(col, row, MouseEvent::Down(Button::Primary), Modifiers::empty())?;
        self.mouse(col, row, MouseEvent::Up, Modifiers::empty())
    }

    pub fn drag(&mut self, start: (usize, usize), end: (usize, usize)) -> Result<(), AppError> {
        self.mouse(start.0, start.1, MouseEvent::Down(Button::Primary), Modifiers::empty())?;
        self.mouse(end.0, end.1, MouseEvent::Move, Modifiers::empty())?;
        self.mouse(end.0, end.1, MouseEvent::Up, Modifiers::empty())
    }

    pub fn resize(&mut self, columns: u16, rows: u16) -> Result<(), AppError> {
        {
            let mut record = self.recording.borrow_mut();
            let time = record.clock;
            record.cast.resize(time, columns, rows);
        }
        self.event(TerminalEvent::Resize(columns, rows))
    }

    pub fn advance(&mut self, elapsed: Duration) -> Result<(), AppError> {
        let time = {
            let mut record = self.recording.borrow_mut();
            record.clock = record.clock.saturating_add(elapsed);
            record.clock
        };
        self.session.app_mut().runtime_mut().advance_host_to(time)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use octara::{rgb, text};
    use std::path::Path;

    #[test]
    fn public_harness_compares_cells_and_exports_replay_and_svg() {
        let mut harness = TestHarness::new(
            TuiOptions::default(),
            Capabilities { color: crate::ColorTier::TrueColor, ..Default::default() },
            (8, 2),
            |_| text("<界>").foreground(rgb(0xff0000)),
        )
        .unwrap();
        let screen = harness.snapshot().unwrap();
        assert_eq!(screen.plain_text(), "<界>\n");
        assert_eq!(screen.cell(1, 0).unwrap().grapheme, "界");
        assert!(screen.cell(2, 0).unwrap().continuation);
        assert_eq!(screen.cell(1, 0).unwrap().foreground, Some([255, 0, 0]));
        screen.assert_golden(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/testing/testdata/wide.snap")).unwrap();
        let svg = SvgExporter::render(&screen);
        assert!(svg.contains("&lt;") && svg.contains("界") && svg.contains("#ff0000"));
        harness.advance(Duration::from_millis(25)).unwrap();
        harness.resize(10, 4).unwrap();
        assert_eq!(harness.snapshot().unwrap().columns, 10);
        let cast = harness.cast();
        assert!(cast.starts_with("{\"version\":2,\"width\":8,\"height\":2}"));
        assert!(cast.contains("[0.025000,\"r\",\"10x4\"]"));
        assert!(cast.contains("\\u001b[?2026h"));
    }
}
