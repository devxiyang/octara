#[cfg(unix)]
#[path = "process/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "process/windows.rs"]
mod platform;

use super::{
    TerminalPaneOptions, keys,
    program_status::{self, ProgramStatuses},
    surface,
};
use crate::TuiTheme;
use octara::prelude::*;
use octara::tui::{FrameBuffer, ProgramStatus};
use std::{
    io,
    num::NonZeroU16,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver as InputReceiver, SyncSender, sync_channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub(super) struct Started {
    pub pane: Arc<Pane>,
    pub updates: Receiver<()>,
    pub child: ManagedChild,
}

pub(super) struct ManagedChild {
    process: Option<platform::Process>,
    pane: Arc<Pane>,
    workers: Workers,
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        let deadline = Instant::now() + Duration::from_millis(150);
        let master = self.pane.master.lock().unwrap_or_else(|error| error.into_inner()).take();
        if let Some(process) = &mut self.process {
            process.terminate(master.as_ref());
        }
        self.workers.stop();
        if let Some(master) = master {
            platform::close_master(master);
        }
        if let Some(mut process) = self.process.take() {
            let deadline = deadline.min(Instant::now() + Duration::from_millis(75));
            while matches!(process.try_reap(), Ok(false)) {
                if Instant::now() >= deadline {
                    let _ = thread::Builder::new().name("octara-pty-reaper".into()).spawn(move || {
                        process.reap();
                    });
                    return;
                }
                thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

#[derive(Default)]
struct Workers {
    cancelled: Arc<AtomicBool>,
    handles: Vec<JoinHandle<()>>,
}

impl Workers {
    fn spawn(&mut self, name: &str, work: impl FnOnce(&AtomicBool) + Send + 'static) -> io::Result<()> {
        let cancelled = self.cancelled.clone();
        self.handles.push(thread::Builder::new().name(name.into()).spawn(move || work(&cancelled))?);
        Ok(())
    }

    fn stop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        let deadline = Instant::now() + Duration::from_millis(75);
        for handle in self.handles.drain(..) {
            while !handle.is_finished() && Instant::now() < deadline {
                platform::cancel(&handle);
                thread::sleep(Duration::from_millis(2));
            }
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
    }
}

type Coordinates = (u16, u16);

struct Viewport {
    parser: vt100::Parser,
    selection: Option<(Coordinates, Coordinates)>,
    program_status: ProgramStatuses,
}

pub(super) struct Pane {
    viewport: Arc<Mutex<Viewport>>,
    master: Mutex<Option<platform::Master>>,
    input: SyncSender<Vec<u8>>,
}

pub(super) fn start(options: &TerminalPaneOptions) -> io::Result<Started> {
    let (rows, columns) = (16, 80);
    let (master, process) = platform::spawn(options, rows, columns)?;
    let parser = vt100::Parser::new(nonzero(rows), nonzero(columns), options.scrollback.min(16384));
    let viewport = Arc::new(Mutex::new(Viewport { parser, selection: None, program_status: ProgramStatuses::default() }));
    let (notice, updates) = bounded_channel(1);
    let (input, read_input) = sync_channel::<Vec<u8>>(64);
    let pane = Arc::new(Pane { viewport: viewport.clone(), input, master: Mutex::new(Some(master)) });
    let mut child = ManagedChild { process: Some(process), pane: pane.clone(), workers: Workers::default() };
    {
        let mut master = pane.master.lock().expect("PTY lock poisoned");
        let output = OutputReader { viewport, notice, input: pane.input.clone() };
        platform::start_io(master.as_mut().expect("opened PTY master"), read_input, output, &mut child.workers)?;
    }
    Ok(Started { pane, updates, child })
}

struct OutputReader {
    viewport: Arc<Mutex<Viewport>>,
    notice: Sender<()>,
    input: SyncSender<Vec<u8>>,
}

impl OutputReader {
    fn update(&self, bytes: &[u8]) {
        let mut state = self.viewport.lock().expect("terminal screen lock poisoned");
        state.program_status.observe(bytes, || {
            let _ = self.input.try_send(program_status::REPLY.to_vec());
        });
        state.parser.process(bytes);
        drop(state);
        let _ = self.notice.send(());
    }

    fn finished(&self) {
        self.viewport.lock().expect("terminal screen lock poisoned").program_status.foreground_ended();
        let _ = self.notice.send(());
    }
}

fn nonzero(value: u16) -> NonZeroU16 {
    NonZeroU16::new(value).unwrap_or(NonZeroU16::MIN)
}

impl Pane {
    pub fn program_status(&self) -> ProgramStatus {
        self.viewport.lock().expect("terminal screen lock poisoned").program_status.current()
    }

    pub fn resize(&self, rows: u16, columns: u16) {
        let mut state = self.viewport.lock().expect("terminal screen lock poisoned");
        if state.parser.screen().size() != (nonzero(rows), nonzero(columns))
            && self.master.lock().expect("PTY lock poisoned").as_ref().is_some_and(|master| platform::resize(master, rows, columns).is_ok())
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
        if self.input.try_send(bytes).is_err() {
            return false;
        }
        state.parser.screen_mut().set_scrollback(0);
        state.selection = None;
        true
    }

    pub fn paste(&self, text: &str) -> bool {
        let state = self.viewport.lock().expect("terminal screen lock poisoned");
        if text.len() > 1024 * 1024 {
            return false;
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
        self.input.try_send(bytes).is_ok()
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
    fn pty_status_updates_read_signal_on_the_octara_clock() {
        use std::{cell::RefCell, rc::Rc};

        let viewport = Arc::new(Mutex::new(Viewport {
            parser: vt100::Parser::new(nonzero(1), nonzero(10), 0),
            selection: None,
            program_status: ProgramStatuses::default(),
        }));
        let (input, _) = sync_channel(1);
        let (notice, updates) = bounded_channel(1);
        let output = OutputReader { viewport: viewport.clone(), input: input.clone(), notice };
        let pane = Arc::new(Pane { viewport, master: Mutex::new(None), input });
        let recorded = Rc::new(RefCell::new(Vec::new()));
        let mut app = octara::App::new(|_, _| unreachable!("signal test has no window"));
        app.build({
            let recorded = recorded.clone();
            move |build| {
                let status = build.signal(ProgramStatus::Idle);
                let revision = build.signal(0_u64);
                super::super::publish_output(build, pane, updates, status, revision);
                let status = status.read_only();
                build.watch(move |read| read.get(status), move |_, status, _| recorded.borrow_mut().push(*status));
            }
        })
        .unwrap();
        output.update(b"\x1b]7501;state=working\x07");
        app.advance_to(Duration::ZERO).unwrap();
        app.advance_to(Duration::from_millis(8)).unwrap();
        output.update(b"\x1b]7501;state=working\x07");
        app.advance_to(Duration::from_millis(8)).unwrap();
        app.advance_to(Duration::from_millis(16)).unwrap();
        output.finished();
        app.advance_to(Duration::from_millis(16)).unwrap();
        app.advance_to(Duration::from_millis(24)).unwrap();
        assert_eq!(*recorded.borrow(), [ProgramStatus::Idle, ProgramStatus::Working, ProgramStatus::Idle]);
    }

    #[test]
    fn saturated_and_disconnected_input_does_not_report_consumption() {
        let (tx, rx) = sync_channel(1);
        let pane = Pane {
            viewport: Arc::new(Mutex::new(Viewport {
                parser: vt100::Parser::new(nonzero(1), nonzero(10), 0),
                selection: None,
                program_status: ProgramStatuses::default(),
            })),
            master: Mutex::new(None),
            input: tx,
        };
        let key = KeyEvent::new(Key::Char('x'), Modifiers::empty());
        assert!(pane.key(&key));
        assert!(!pane.key(&key));
        assert!(!pane.paste("text"));
        drop(rx);
        assert!(!pane.key(&key));
    }

    #[test]
    fn dropping_the_pane_closes_master_and_terminates_descendants() {
        use std::fs;

        let marker = std::env::temp_dir().join(format!("octara-pty-cleanup-{}-{:?}", std::process::id(), thread::current().id()));
        let command = vec![
            "/bin/sh".into(),
            "-c".into(),
            r#"( trap '' HUP; printf WORKER; sleep 1; printf orphaned > "$1" ) & wait"#.into(),
            "octara-pty-test".into(),
            marker.as_os_str().to_owned(),
        ];
        let Started { pane, child, .. } = start(&TerminalPaneOptions { command, ..Default::default() }).unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        while !pane.viewport.lock().unwrap().parser.screen().contents().contains("WORKER") {
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(4));
        }
        let started = Instant::now();
        drop(child);
        assert!(started.elapsed() < Duration::from_millis(500));
        assert!(pane.master.lock().unwrap().is_none());
        assert!(!pane.key(&KeyEvent::new(Key::Char('x'), Modifiers::empty())));
        thread::sleep(Duration::from_millis(1100));
        let left_alive = marker.exists();
        if left_alive {
            fs::remove_file(&marker).unwrap();
        }
        assert!(!left_alive);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn dropping_the_pane_kills_a_separate_background_job_group() {
        let marker = std::env::temp_dir().join(format!("octara-pty-job-{}-{:?}", std::process::id(), thread::current().id()));
        let command = vec![
            "/bin/bash".into(),
            "--noprofile".into(),
            "--norc".into(),
            "-c".into(),
            r#"set -m
               ( trap '' HUP TERM; printf 'WORKER\n'; sleep 1; printf orphaned > "$1" ) &
               printf 'JOB %s %s\n' "$$" "$!"
               wait"#
                .into(),
            "octara-pty-test".into(),
            marker.as_os_str().to_owned(),
        ];
        let Started { pane, child, .. } = start(&TerminalPaneOptions { command, ..Default::default() }).unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        let (shell, worker) = loop {
            let output = pane.viewport.lock().unwrap().parser.screen().contents();
            if output.contains("WORKER")
                && let Some(job) = output.lines().find_map(|line| line.strip_prefix("JOB "))
                && let Some((shell, worker)) = job.split_once(' ')
                && let (Ok(shell), Ok(worker)) = (shell.parse::<libc::pid_t>(), worker.parse::<libc::pid_t>())
                && unsafe { libc::getsid(worker) } == shell
            {
                break (shell, worker);
            }
            assert!(Instant::now() < until, "{output}");
            thread::sleep(Duration::from_millis(4));
        };
        assert_eq!(unsafe { libc::getpgid(worker) }, worker, "job control must create a separate process group");
        let master = pane.master.lock().unwrap();
        assert_eq!(master.as_ref().unwrap().process_group_leader(), Some(shell));
        drop(master);
        let started = Instant::now();
        drop(child);
        assert!(started.elapsed() < Duration::from_millis(500));
        thread::sleep(Duration::from_millis(1100));
        let left_alive = marker.exists();
        if left_alive {
            std::fs::remove_file(&marker).unwrap();
        }
        assert!(!left_alive, "the separate background job survived pane cleanup");
    }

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

    #[test]
    fn real_pty_answers_probes_and_keeps_final_status_after_exit() {
        let script = r#"
            stty raw -echo || exit 1
            printf '\033]7501;?\033\\'
            reply=$(dd bs=1 count=10 2>/dev/null)
            [ "$reply" = "$(printf '\033]7501;?\033\\')" ] || exit 2
            printf 'READY\033]7501;state=blocked:kind=auth\033\\'
            dd bs=1 count=1 >/dev/null 2>&1
            printf '\033]7501;state=done\007\033]7501;state=working:id=cleanup\007'
        "#;
        let command = vec!["/bin/sh".into(), "-c".into(), script.into()];
        let started = start(&TerminalPaneOptions { command, ..Default::default() }).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while started.pane.program_status() != ProgramStatus::Blocked(octara::tui::BlockedReason::Auth) {
            assert!(Instant::now() < deadline, "child did not receive the OSC 7501 capability reply");
            thread::sleep(Duration::from_millis(4));
        }
        assert!(started.pane.key(&KeyEvent::new(Key::Char('x'), Modifiers::empty())));
        while started.pane.program_status() != ProgramStatus::Done {
            assert!(Instant::now() < deadline, "child exit did not remove transient status");
            thread::sleep(Duration::from_millis(4));
        }
        assert_eq!(started.pane.viewport.lock().unwrap().parser.screen().contents(), "READY");
    }
}
