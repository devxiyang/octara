use super::*;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::mpsc::TryRecvError;

pub(super) struct Group(libc::pid_t);

impl Group {
    pub(super) fn new(child: &dyn Child) -> io::Result<Self> {
        // portable-pty calls setsid before it execs the command.
        let leader = child.process_id().and_then(|pid| libc::pid_t::try_from(pid).ok()).filter(|&pid| pid > 1);
        leader.map(Self).ok_or_else(|| io::Error::other("PTY child has no session leader"))
    }

    pub(super) fn terminate(self, master: Option<&(dyn MasterPty + Send)>) {
        let foreground = master.and_then(MasterPty::process_group_leader);
        let host = unsafe { libc::getpgrp() };
        for group in [foreground.filter(|&group| group != self.0), Some(self.0)].into_iter().flatten() {
            if group > 1 && group != host {
                unsafe { libc::kill(-group, libc::SIGKILL) };
            }
        }
    }
}

pub(super) fn close_master(master: Box<dyn MasterPty + Send>) {
    drop(master);
}

pub(super) fn cancel(_: &JoinHandle<()>) {}

pub(super) fn start_io(
    master: &(dyn MasterPty + Send),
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
