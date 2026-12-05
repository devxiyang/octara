use libc::{c_int, pid_t};
use std::{
    fs,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    ptr,
    time::Instant,
};

pub(super) fn signal_members(sid: pid_t, signal: c_int, deadline: Instant) -> bool {
    let Ok(entries) = fs::read_dir("/proc") else { return false };
    let mut sent = false;
    for entry in entries.flatten() {
        if Instant::now() >= deadline {
            break;
        }
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse::<pid_t>().ok()) else { continue };
        if pid > 1 && unsafe { libc::getsid(pid) } == sid {
            sent |= signal_member(pid, sid, signal);
        }
    }
    sent
}

fn signal_member(pid: pid_t, sid: pid_t, signal: c_int) -> bool {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        return false;
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd as c_int) };
    let mut ready = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // Check the session again after pinning the process and skip exited tasks.
    // Sending via the pidfd cannot hit a different process with a recycled PID.
    unsafe {
        libc::getsid(pid) == sid
            && libc::poll(&mut ready, 1, 0) == 0
            && libc::syscall(libc::SYS_pidfd_send_signal, fd.as_raw_fd(), signal, ptr::null::<libc::siginfo_t>(), 0) == 0
    }
}
