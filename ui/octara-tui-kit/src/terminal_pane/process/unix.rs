use super::*;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::{
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    sync::mpsc::TryRecvError,
};

#[cfg(target_os = "macos")]
#[path = "session/darwin.rs"]
mod session;
#[cfg(any(target_os = "linux", target_os = "android"))]
#[path = "session/linux.rs"]
mod session;

pub(super) type Master = Box<dyn MasterPty + Send>;

pub(super) struct Process {
    child: Box<dyn Child + Send + Sync>,
    sid: libc::pid_t,
}

pub(super) fn spawn(options: &TerminalPaneOptions, rows: u16, columns: u16) -> io::Result<(Master, Process)> {
    let pair = native_pty_system().openpty(dimensions(rows, columns)).map_err(io::Error::other)?;
    let mut command = match options.command.split_first() {
        Some((program, args)) => {
            let mut command = CommandBuilder::new(program);
            command.args(args);
            command
        }
        None => CommandBuilder::new_default_prog(),
    };
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    if let Some(directory) = &options.working_directory {
        command.cwd(directory);
    }
    let mut child = pair.slave.spawn_command(command).map_err(io::Error::other)?;
    // portable-pty calls setsid before exec. The child's PID is also the new SID.
    let Some(sid) = child.process_id().and_then(|pid| libc::pid_t::try_from(pid).ok()).filter(|&pid| pid > 1) else {
        let _ = child.kill();
        return Err(io::Error::other("PTY child has no session leader"));
    };
    Ok((pair.master, Process { child, sid }))
}

impl Process {
    pub(super) fn terminate(&mut self, _master: Option<&Master>) {
        // Keep the leader unreaped through all scans so the SID cannot be recycled.
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "android"))]
        self.terminate_session();
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
        if let Some(group) = _master.as_ref().and_then(|master| master.process_group_leader())
            && group > 1
            && unsafe { libc::getsid(group) } == self.sid
        {
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
        // The initial group ID is pinned by the unreaped child, even if the scan was unavailable.
        unsafe { libc::kill(-self.sid, libc::SIGKILL) };
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "android"))]
    fn terminate_session(&self) {
        let deadline = Instant::now() + Duration::from_millis(75);
        for signal in [libc::SIGHUP, libc::SIGTERM, libc::SIGKILL] {
            if signal == libc::SIGKILL {
                // Re-scan for children forked during shutdown and for groups whose leader has exited.
                while Instant::now() < deadline && session::signal_members(self.sid, signal, deadline) {
                    thread::sleep(Duration::from_millis(2).min(deadline.saturating_duration_since(Instant::now())));
                }
            } else {
                let grace_end = Instant::now() + Duration::from_millis(15);
                if session::signal_members(self.sid, signal, grace_end) {
                    thread::sleep(grace_end.saturating_duration_since(Instant::now()));
                }
            }
        }
    }

    pub(super) fn try_reap(&mut self) -> io::Result<bool> {
        self.child.try_wait().map(|status| status.is_some())
    }

    pub(super) fn reap(&mut self) {
        let _ = self.child.wait();
    }
}

fn dimensions(rows: u16, cols: u16) -> PtySize {
    PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }
}

pub(super) fn resize(master: &Master, rows: u16, columns: u16) -> io::Result<()> {
    master.resize(dimensions(rows, columns)).map_err(io::Error::other)
}

pub(super) fn close_master(master: Master) {
    drop(master);
}

pub(super) fn cancel(_: &JoinHandle<()>) {}

pub(super) fn start_io(
    master: &mut Master,
    input: InputReceiver<Vec<u8>>,
    viewport: Arc<Mutex<Viewport>>,
    notice: Sender<()>,
    workers: &mut Workers,
) -> io::Result<()> {
    let master = master.as_raw_fd().ok_or(io::ErrorKind::Unsupported)?;
    let fd = unsafe { libc::fcntl(master, libc::F_DUPFD_CLOEXEC, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    workers.spawn("octara-pty-io", move |stop| pump(fd, input, &viewport, &notice, stop))
}

fn pump(fd: OwnedFd, input: InputReceiver<Vec<u8>>, viewport: &Mutex<Viewport>, notice: &Sender<()>, stop: &AtomicBool) {
    let fd_number = fd.as_raw_fd();
    let mut buffer = [0; 8192];
    let mut pending = Vec::new();
    let mut offset = 0;
    while !stop.load(Ordering::Acquire) {
        if offset == pending.len() {
            match input.try_recv() {
                Ok(bytes) => {
                    pending = bytes;
                    offset = 0;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => return,
            }
        }
        let writing = offset < pending.len();
        let mut ready = libc::pollfd { fd: fd_number, events: libc::POLLIN | if writing { libc::POLLOUT } else { 0 }, revents: 0 };
        if unsafe { libc::poll(&mut ready, 1, 10) } < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
        if ready.revents & libc::POLLIN != 0 {
            let read = unsafe { libc::read(fd_number, buffer.as_mut_ptr().cast(), buffer.len()) };
            if read > 0 {
                update_output(viewport, notice, &buffer[..read as usize]);
            } else if read == 0 || !retry_io() {
                return;
            }
        } else if ready.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
            return;
        }
        if writing && ready.revents & libc::POLLOUT != 0 {
            let bytes = &pending[offset..];
            let written = unsafe { libc::write(fd_number, bytes.as_ptr().cast(), bytes.len()) };
            if written > 0 {
                offset += written as usize;
            } else if written == 0 || !retry_io() {
                return;
            }
        }
    }
}

fn retry_io() -> bool {
    matches!(io::Error::last_os_error().kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock)
}
