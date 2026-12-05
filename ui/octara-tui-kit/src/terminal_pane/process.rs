use super::{TerminalPaneOptions, keys, surface};
use crate::TuiTheme;
use octara::prelude::*;
use octara::tui::FrameBuffer;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::{
    io::{self, Read, Write},
    num::NonZeroU16,
    sync::{
        Arc, Mutex,
        mpsc::{SyncSender, sync_channel},
    },
    thread,
};

pub(super) struct Started {
    pub pane: Arc<Pane>,
    pub updates: Receiver<()>,
    pub child: ManagedChild,
}

pub(super) struct ManagedChild(Box<dyn Child + Send + Sync>);

impl Drop for ManagedChild {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

type Coordinates = (u16, u16);

struct Viewport {
    parser: vt100::Parser,
    selection: Option<(Coordinates, Coordinates)>,
}

pub(super) struct Pane {
    viewport: Arc<Mutex<Viewport>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    input: SyncSender<Vec<u8>>,
}

pub(super) fn start(options: &TerminalPaneOptions) -> io::Result<Started> {
    let size = dimensions(16, 80);
    let pair = native_pty_system().openpty(size).map_err(io::Error::other)?;
    let mut command = if let Some(program) = options.command.first() {
        let mut command = CommandBuilder::new(program);
        command.args(&options.command[1..]);
        command
    } else {
        CommandBuilder::new_default_prog()
    };
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    if let Some(directory) = &options.working_directory {
        command.cwd(directory);
    }
    let mut output = pair.master.try_clone_reader().map_err(io::Error::other)?;
    let mut writer = pair.master.take_writer().map_err(io::Error::other)?;
    let child = ManagedChild(pair.slave.spawn_command(command).map_err(io::Error::other)?);
    drop(pair.slave);
    let parser = vt100::Parser::new(nonzero(size.rows), nonzero(size.cols), options.scrollback.min(16384));
    let viewport = Arc::new(Mutex::new(Viewport { parser, selection: None }));
    let write_to_screen = viewport.clone();
    let (notice, updates) = bounded_channel(1);
    let (input, read_input) = sync_channel::<Vec<u8>>(64);
    thread::Builder::new().name("octara-pty-input".into()).spawn(move || {
        while let Ok(chunk) = read_input.recv() {
            if writer.write_all(&chunk).is_err() {
                break;
            }
        }
    })?;
    thread::Builder::new().name("octara-pty-output".into()).spawn(move || {
        let mut buffer = [0; 8192];
        loop {
            match output.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    let mut screen = write_to_screen.lock().expect("terminal screen lock poisoned");
                    screen.parser.process(&buffer[..count]);
                    drop(screen);
                    let _ = notice.send(());
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    })?;
    let pane = Arc::new(Pane { viewport, input, master: Mutex::new(pair.master) });
    Ok(Started { pane, updates, child })
}

fn nonzero(value: u16) -> NonZeroU16 {
    NonZeroU16::new(value).unwrap_or(NonZeroU16::MIN)
}

fn dimensions(rows: u16, columns: u16) -> PtySize {
    PtySize { rows, cols: columns, pixel_width: 0, pixel_height: 0 }
}

impl Pane {
    pub fn resize(&self, rows: u16, columns: u16) {
        let mut state = self.viewport.lock().expect("terminal screen lock poisoned");
        if state.parser.screen().size() != (nonzero(rows), nonzero(columns))
            && self.master.lock().expect("PTY lock poisoned").resize(dimensions(rows, columns)).is_ok()
        {
            state.parser.set_size(nonzero(rows), nonzero(columns));
            state.selection = None;
        }
    }

    pub fn capture(&self, theme: TuiTheme, focused: bool) -> FrameBuffer {
        let state = self.viewport.lock().expect("terminal screen lock poisoned");
        surface::capture(state.parser.screen(), theme, focused, state.selection)
    }

    pub fn key(&self, event: &KeyEvent) -> bool {
        let mut state = self.viewport.lock().expect("terminal screen lock poisoned");
        let Some(bytes) = keys::encode(event, state.parser.screen().application_cursor()) else { return false };
        state.parser.screen_mut().set_scrollback(0);
        state.selection = None;
        let _ = self.input.try_send(bytes);
        true
    }

    pub fn paste(&self, text: &str) {
        let state = self.viewport.lock().expect("terminal screen lock poisoned");
        if text.len() > 1024 * 1024 {
            return;
        }
        let mut bytes = Vec::new();
        if state.parser.screen().bracketed_paste() {
            bytes.extend_from_slice(b"\x1b[200~");
            // A child must see exactly one closing marker for the paste.
            bytes.extend(text.bytes().filter(|&byte| byte != 0x1b));
            bytes.extend_from_slice(b"\x1b[201~");
        } else {
            bytes.extend(text.bytes().filter(|&byte| byte != 0x1b));
        }
        let _ = self.input.try_send(bytes);
    }

    pub fn scroll(&self, older: bool) {
        let mut state = self.viewport.lock().expect("terminal screen lock poisoned");
        let screen = state.parser.screen_mut();
        let page = usize::from(screen.size().0.get()).saturating_sub(1).max(1);
        let offset = if older { screen.scrollback().saturating_add(page) } else { screen.scrollback().saturating_sub(page) };
        screen.set_scrollback(offset);
        state.selection = None;
    }

    pub fn select(&self, phase: DragPhase, position: Coordinates) {
        let mut state = self.viewport.lock().expect("terminal screen lock poisoned");
        let (rows, cols) = state.parser.screen().size();
        let point = (position.0.min(rows.get() - 1), position.1.min(cols.get() - 1));
        match (phase, state.selection) {
            (DragPhase::Start, _) => state.selection = Some((point, point)),
            (DragPhase::Move | DragPhase::End, Some((anchor, _))) => state.selection = Some((anchor, point)),
            (DragPhase::Cancel, _) => state.selection = None,
            _ => {}
        }
    }

    pub fn selection(&self) -> Option<String> {
        let state = self.viewport.lock().expect("terminal screen lock poisoned");
        let (a, b) = state.selection?;
        let ((ar, ac), (br, bc)) = (a.min(b), a.max(b));
        Some(state.parser.screen().contents_between(ar, ac, br, bc.saturating_add(1)))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn real_pty_forwards_input_and_resizes_a_foreground_process() {
        let command =
            vec!["/bin/sh".into(), "-c".into(), "printf READY; IFS= read -r line; printf '\\nGot:%s\\n' \"$line\"; stty size".into()];
        let started = start(&TerminalPaneOptions { command, ..Default::default() }).unwrap();
        let capture = || started.pane.viewport.lock().unwrap().parser.screen().contents();
        let until = Instant::now() + Duration::from_secs(3);
        while !capture().contains("READY") {
            assert!(Instant::now() < until, "PTY failed to start");
            thread::sleep(Duration::from_millis(4));
        }
        started.pane.resize(9, 41);
        started.pane.key(&KeyEvent::new(Key::Char('x'), Modifiers::empty()));
        started.pane.key(&KeyEvent::new(Key::Enter, Modifiers::empty()));
        while !capture().contains("9 41") {
            assert!(Instant::now() < until, "{}", capture());
            thread::sleep(Duration::from_millis(4));
        }
        assert!(capture().contains("Got:x"));
    }
}
