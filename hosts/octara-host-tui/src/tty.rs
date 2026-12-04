#[cfg(unix)]
#[path = "tty/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "tty/windows.rs"]
mod platform;
mod probe;

use crate::{Capabilities, TuiOptions};
use std::io;
use std::sync::{
    Arc, Mutex, Once, Weak,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use platform::Raw;

const TERMINAL_BUSY: &str = "a terminal host already owns the console";
static OWNED: AtomicBool = AtomicBool::new(false);
static PANIC_INSTALL: Once = Once::new();
static ACTIVE: Mutex<Option<Weak<Restoration>>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Ready {
    pub count: usize,
    pub resize: bool,
    pub interrupt: bool,
    pub closed: bool,
}

pub(crate) struct Terminal {
    restoration: Arc<Restoration>,
}

struct Restoration {
    raw: Raw,
    reset: Mutex<Vec<u8>>,
    #[cfg(feature = "inline-images")]
    graphics_cleanup: Mutex<Vec<u8>>,
    restored: AtomicBool,
}

impl Restoration {
    fn finish(&self, abort: bool) {
        if !self.restored.swap(true, Ordering::AcqRel) {
            // Cancel an unfinished CSI/APC and end synchronized output even
            // when a transport failure interrupted the write mid-sequence.
            if abort {
                let _ = self.raw.write(b"\x18\x1b\\\x1b[?2026l");
            }
            #[cfg(feature = "inline-images")]
            if let Ok(cleanup) = self.graphics_cleanup.lock() {
                let _ = self.raw.write(&cleanup);
            }
            if let Ok(reset) = self.reset.lock()
                && !reset.is_empty()
            {
                let _ = self.raw.write(&reset);
            }
            self.raw.restore();
        }
    }
}

#[derive(Clone)]
pub(crate) struct Output(Arc<Restoration>);

impl crate::FrameWriter for Output {
    fn write_control(&mut self, command: &[u8]) -> io::Result<bool> {
        if self.0.restored.load(Ordering::Acquire) {
            return Ok(false);
        }
        self.0.raw.write(command).map(|()| true)
    }

    fn local_clipboard(&self) -> bool {
        true
    }

    fn write_frame(&mut self, frame: &[u8]) -> io::Result<()> {
        if self.0.restored.load(Ordering::Acquire) {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "terminal mode has been restored"));
        }
        let result = self.0.raw.write(frame);
        if result.is_err() {
            self.0.finish(true);
        }
        result
    }

    #[cfg(feature = "inline-images")]
    fn graphics_cleanup(&mut self, commands: &[u8]) {
        if let Ok(mut cleanup) = self.0.graphics_cleanup.lock() {
            cleanup.clear();
            cleanup.extend_from_slice(commands);
        }
    }

    fn close(&mut self, cleanup: &[u8]) {
        if self.0.restored.load(Ordering::Acquire) {
            return;
        }
        let written = self.0.raw.write(cleanup).is_ok();
        if !written {
            self.0.finish(true);
        }
        #[cfg(feature = "inline-images")]
        if written {
            self.graphics_cleanup(&[]);
        }
    }
}

pub(crate) struct Startup {
    pub terminal: Terminal,
    pub capabilities: Capabilities,
    pub input: Vec<u8>,
    pub cursor_row: Option<usize>,
    pub pending: Ready,
}

impl Terminal {
    pub fn open(options: TuiOptions) -> io::Result<Startup> {
        if OWNED.swap(true, Ordering::AcqRel) {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, TERMINAL_BUSY));
        }
        let raw = match Raw::open() {
            Ok(raw) => raw,
            Err(error) => {
                OWNED.store(false, Ordering::Release);
                return Err(error);
            }
        };
        let terminal = Terminal {
            restoration: Arc::new(Restoration {
                raw,
                reset: Mutex::new(Vec::new()),
                #[cfg(feature = "inline-images")]
                graphics_cleanup: Mutex::new(Vec::new()),
                restored: AtomicBool::new(false),
            }),
        };
        PANIC_INSTALL.call_once(|| {
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                let active = ACTIVE.lock().ok().and_then(|slot| slot.as_ref()?.upgrade());
                if let Some(restoration) = active {
                    restoration.finish(true);
                }
                previous(info);
            }));
        });
        *ACTIVE.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(Arc::downgrade(&terminal.restoration));

        let mut query = probe::QUERY.to_vec();
        #[cfg(feature = "inline-images")]
        query.extend_from_slice(probe::GRAPHICS_QUERY);
        query.extend_from_slice(probe::DA);
        let until = Instant::now() + Duration::from_millis(50);
        terminal.restoration.raw.write_probe(&query, until)?;
        let mut probe = probe::Probe::new();
        let mut bytes = [0; 4096];
        let mut pending = Ready::default();
        while !probe.complete {
            let remaining = until.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let ready = terminal.read(Some(remaining), &mut bytes)?;
            pending.interrupt |= ready.interrupt;
            pending.resize |= ready.resize;
            pending.closed |= ready.closed;
            if ready.closed || ready.interrupt {
                break;
            }
            probe.parse(&bytes[..ready.count]);
        }

        let capabilities = probe.capabilities;
        let cursor_row = probe.cursor_row;
        let (enable, reset) = mode_sequences(options, capabilities, probe.mode_2027_enabled);
        *terminal.restoration.reset.lock().unwrap_or_else(|poison| poison.into_inner()) = reset;
        terminal.send(&enable)?;
        Ok(Startup { terminal, capabilities, input: probe.into_input(), cursor_row, pending })
    }

    pub fn output(&self) -> Output {
        Output(self.restoration.clone())
    }

    pub fn send(&self, bytes: &[u8]) -> io::Result<()> {
        self.restoration.raw.write(bytes)
    }

    pub fn query_cursor(&self, deadline: Instant) -> io::Result<()> {
        self.restoration.raw.write_probe(b"\x1b[6n", deadline)
    }

    pub fn size(&self) -> io::Result<(u16, u16)> {
        self.restoration.raw.size()
    }

    pub fn wake(&self) -> Arc<dyn Fn() + Send + Sync> {
        self.restoration.raw.wake()
    }

    pub fn read(&self, timeout: Option<Duration>, bytes: &mut [u8]) -> io::Result<Ready> {
        self.restoration.raw.read(timeout, bytes)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.restoration.finish(false);
        *ACTIVE.lock().unwrap_or_else(|poison| poison.into_inner()) = None;
        OWNED.store(false, Ordering::Release);
    }
}

pub(crate) fn mode_sequences(options: TuiOptions, capabilities: Capabilities, mode_2027_enabled: bool) -> (Vec<u8>, Vec<u8>) {
    let mut enable = Vec::new();
    let mut reset = Vec::new();
    if options.alternate() {
        enable.extend_from_slice(b"\x1b[?1049h");
    }
    enable.extend_from_slice(b"\x1b[?2004h\x1b[?1004h");
    reset.extend_from_slice(b"\x1b[?2026l\x1b[?2004l\x1b[?1004l\x1b[?7h\x1b[0m\x1b[0 q\x1b[?25h");
    if options.mouse() {
        enable.extend_from_slice(b"\x1b[?1003h\x1b[?1006h");
        reset.extend_from_slice(b"\x1b[?1006l\x1b[?1003l");
    }
    if capabilities.grapheme_clusters && !mode_2027_enabled {
        enable.extend_from_slice(b"\x1b[?2027h");
        reset.extend_from_slice(b"\x1b[?2027l");
    }
    if capabilities.kitty_keyboard {
        enable.extend_from_slice(b"\x1b[>11u");
        reset.extend_from_slice(b"\x1b[<u");
    } else {
        enable.extend_from_slice(b"\x1b[>4;2m");
        reset.extend_from_slice(b"\x1b[>4m");
    }
    if options.alternate() {
        reset.extend_from_slice(b"\x1b[?1049l");
    }
    (enable, reset)
}

fn write_complete(mut bytes: &[u8], mut write: impl FnMut(&[u8]) -> io::Result<usize>) -> io::Result<()> {
    while !bytes.is_empty() {
        match write(bytes) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::WriteZero, "terminal made no write progress")),
            Ok(count) => bytes = &bytes[count..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod transport_tests {
    use super::*;

    #[test]
    fn retries_interruption_and_resumes_at_first_unsent_byte() {
        let frame = b"abcdef";
        let mut calls = 0;
        write_complete(frame, |bytes| {
            calls += 1;
            match calls {
                1 => Err(io::ErrorKind::Interrupted.into()),
                2 => {
                    assert_eq!(bytes, frame);
                    Ok(2)
                }
                3 => {
                    assert_eq!(bytes, b"cdef");
                    Ok(4)
                }
                _ => unreachable!(),
            }
        })
        .unwrap();
        assert_eq!(calls, 3);
        assert_eq!(write_complete(frame, |_| Ok(0)).unwrap_err().kind(), io::ErrorKind::WriteZero);
    }
}
