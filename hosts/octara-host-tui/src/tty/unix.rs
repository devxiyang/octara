use super::Ready;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::{
    Arc,
    atomic::{AtomicI32, AtomicU8, Ordering},
};
use std::time::{Duration, Instant};

const INPUT: RawFd = libc::STDIN_FILENO;
const OUTPUT: RawFd = libc::STDOUT_FILENO;
const SIGNALS: [libc::c_int; 5] = [libc::SIGWINCH, libc::SIGINT, libc::SIGTERM, libc::SIGTSTP, libc::SIGCONT];
const RESIZE: u8 = 1;
const INTERRUPT: u8 = 2;
const CLOSE: u8 = 4;
const STOP: u8 = 8;
const CONTINUE: u8 = 16;
static SIGNAL_FD: AtomicI32 = AtomicI32::new(-1);
static PENDING: AtomicU8 = AtomicU8::new(0);

extern "C" fn signal(sig: libc::c_int) {
    let bit = match sig {
        libc::SIGWINCH => RESIZE,
        libc::SIGINT => INTERRUPT,
        libc::SIGTSTP => STOP,
        libc::SIGCONT => CONTINUE,
        _ => CLOSE,
    };
    PENDING.fetch_or(bit, Ordering::Release);
    let fd = SIGNAL_FD.load(Ordering::Acquire);
    if fd >= 0 {
        // write is async-signal-safe. Preserve the interrupted thread's errno.
        unsafe {
            #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "dragonfly"))]
            let errno = libc::__error();
            #[cfg(any(target_os = "linux", target_os = "hurd", target_os = "redox", target_os = "emscripten"))]
            let errno = libc::__errno_location();
            #[cfg(any(target_os = "android", target_os = "netbsd", target_os = "openbsd"))]
            let errno = libc::__errno();
            #[cfg(any(target_os = "solaris", target_os = "illumos"))]
            let errno = libc::___errno();
            let saved = *errno;
            libc::write(fd, b"w".as_ptr().cast(), 1);
            *errno = saved;
        }
    }
}

pub(super) struct Raw {
    original: libc::termios,
    handlers: [libc::sigaction; SIGNALS.len()],
    reader: OwnedFd,
    writer: Arc<OwnedFd>,
}

impl Raw {
    pub fn open() -> io::Result<Self> {
        // All calls here use initialized descriptors. Failed get operations
        // leave the out-parameter unread.
        unsafe {
            if libc::isatty(INPUT) != 1 || libc::isatty(OUTPUT) != 1 {
                return Err(io::Error::new(io::ErrorKind::NotConnected, "standard input and output must be terminals"));
            }
            let mut original = MaybeUninit::uninit();
            check(libc::tcgetattr(INPUT, original.as_mut_ptr()))?;
            let original = original.assume_init();
            let mut pipe = [-1; 2];
            check(libc::pipe(pipe.as_mut_ptr()))?;
            let reader = OwnedFd::from_raw_fd(pipe[0]);
            let writer = Arc::new(OwnedFd::from_raw_fd(pipe[1]));
            for fd in pipe {
                check(libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK))?;
                check(libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC))?;
            }
            enter_raw(original)?;
            let mut handlers = [std::mem::zeroed(); SIGNALS.len()];
            let action = signal_action();
            PENDING.store(0, Ordering::Release);
            SIGNAL_FD.store(writer.as_raw_fd(), Ordering::Release);
            for (i, sig) in SIGNALS.into_iter().enumerate() {
                if let Err(error) = check(libc::sigaction(sig, &action, &mut handlers[i])) {
                    for (&signal, old) in SIGNALS[..i].iter().zip(&handlers) {
                        libc::sigaction(signal, old, std::ptr::null_mut());
                    }
                    SIGNAL_FD.store(-1, Ordering::Release);
                    libc::tcsetattr(INPUT, libc::TCSANOW, &original);
                    return Err(error);
                }
            }
            Ok(Self { original, handlers, reader, writer })
        }
    }

    pub fn park(&self) -> io::Result<()> {
        // Keep the parent's signal handlers installed while a foreground child runs.
        check(unsafe { libc::tcsetattr(INPUT, libc::TCSANOW, &self.original) })
    }

    pub fn resume(&self) -> io::Result<()> {
        PENDING.fetch_and(!(INTERRUPT | CONTINUE), Ordering::AcqRel);
        enter_raw(self.original)
    }

    pub fn stop(&self) -> io::Result<()> {
        // Re-raise the ordinary job-control signal after the outer guard parks the terminal.
        unsafe {
            let mut default: libc::sigaction = std::mem::zeroed();
            default.sa_sigaction = libc::SIG_DFL;
            libc::sigemptyset(&mut default.sa_mask);
            check(libc::sigaction(libc::SIGTSTP, &default, std::ptr::null_mut()))?;
            let stopped = check(libc::raise(libc::SIGTSTP));
            let restored = check(libc::sigaction(libc::SIGTSTP, &signal_action(), std::ptr::null_mut()));
            stopped.and(restored)
        }
    }

    pub fn restore(&self) {
        SIGNAL_FD.store(-1, Ordering::Release);
        // Restore action structs saved by sigaction and termios from tcgetattr.
        unsafe {
            for (sig, old) in SIGNALS.into_iter().zip(&self.handlers) {
                libc::sigaction(sig, old, std::ptr::null_mut());
            }
            libc::tcsetattr(INPUT, libc::TCSANOW, &self.original);
        }
    }

    pub fn write(&self, bytes: &[u8]) -> io::Result<()> {
        super::write_complete(bytes, write_once)
    }

    pub fn write_probe(&self, bytes: &[u8], deadline: Instant) -> io::Result<()> {
        // Temporarily select nonblocking output so the probe deadline also
        // covers a terminal whose output buffer is already full.
        let flags = unsafe { libc::fcntl(OUTPUT, libc::F_GETFL) };
        check(flags)?;
        check(unsafe { libc::fcntl(OUTPUT, libc::F_SETFL, flags | libc::O_NONBLOCK) })?;
        let result = super::write_complete(bytes, |chunk| {
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "terminal probe write timed out"));
                }
                match write_once(chunk) {
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        let mut fd = libc::pollfd { fd: OUTPUT, events: libc::POLLOUT, revents: 0 };
                        check(unsafe { libc::poll(&mut fd, 1, remaining.as_millis() as i32) })?;
                    }
                    result => return result,
                }
            }
        });
        let restored = check(unsafe { libc::fcntl(OUTPUT, libc::F_SETFL, flags) });
        result.and(restored)
    }

    pub fn size(&self) -> io::Result<(u16, u16)> {
        let mut size = MaybeUninit::<libc::winsize>::uninit();
        // TIOCGWINSZ initializes the winsize on success.
        let size = unsafe {
            check(libc::ioctl(OUTPUT, libc::TIOCGWINSZ, size.as_mut_ptr()))?;
            size.assume_init()
        };
        Ok((if size.ws_col == 0 { 80 } else { size.ws_col }, if size.ws_row == 0 { 24 } else { size.ws_row }))
    }

    pub fn wake(&self) -> Arc<dyn Fn() + Send + Sync> {
        let writer = self.writer.clone();
        Arc::new(move || {
            // A full pipe already has a wake queued.
            unsafe { libc::write(writer.as_raw_fd(), b"w".as_ptr().cast(), 1) };
        })
    }

    pub fn read(&self, timeout: Option<Duration>, bytes: &mut [u8]) -> io::Result<Ready> {
        let mut fds = [
            libc::pollfd { fd: INPUT, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: self.reader.as_raw_fd(), events: libc::POLLIN, revents: 0 },
        ];
        let millis = timeout.map_or(-1, |timeout| timeout.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32);
        // poll and read borrow fixed-size initialized Rust buffers.
        unsafe {
            if let Err(error) = check(libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, millis))
                && error.kind() != io::ErrorKind::Interrupted
            {
                return Err(error);
            }
            if fds[1].revents & libc::POLLIN != 0 {
                let mut drain = [0_u8; 4096];
                libc::read(fds[1].fd, drain.as_mut_ptr().cast(), drain.len());
            }
            let signals = PENDING.swap(0, Ordering::AcqRel);
            let mut ready = Ready {
                resize: signals & RESIZE != 0,
                interrupt: signals & INTERRUPT != 0,
                suspend: signals & STOP != 0,
                resumed: signals & CONTINUE != 0,
                closed: signals & CLOSE != 0 || fds[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0,
                count: 0,
            };
            if fds[0].revents & libc::POLLIN != 0 {
                let count = libc::read(INPUT, bytes.as_mut_ptr().cast(), bytes.len());
                if count > 0 {
                    ready.count = count as usize;
                } else if count == 0 {
                    ready.closed = true;
                } else {
                    let error = io::Error::last_os_error();
                    if !matches!(error.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) {
                        return Err(error);
                    }
                }
            }
            Ok(ready)
        }
    }
}

fn signal_action() -> libc::sigaction {
    // POSIX signal actions contain a platform-defined mask and handler.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = signal as *const () as usize;
        libc::sigemptyset(&mut action.sa_mask);
        action
    }
}

fn enter_raw(mut mode: libc::termios) -> io::Result<()> {
    // Work on a copy of the original terminal settings.
    unsafe {
        libc::cfmakeraw(&mut mode);
        mode.c_cc[libc::VMIN] = 1;
        mode.c_cc[libc::VTIME] = 0;
        check(libc::tcsetattr(INPUT, libc::TCSANOW, &mode))
    }
}

fn write_once(bytes: &[u8]) -> io::Result<usize> {
    // The whole synchronized frame reaches this call on the normal path.
    let count = unsafe { libc::write(OUTPUT, bytes.as_ptr().cast(), bytes.len()) };
    if count < 0 { Err(io::Error::last_os_error()) } else { Ok(count as usize) }
}

fn check(result: libc::c_int) -> io::Result<()> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}
