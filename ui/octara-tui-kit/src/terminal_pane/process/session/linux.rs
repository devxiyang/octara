use libc::{c_int, pid_t};
use std::{
    fs, io,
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
            sent |= signal_member(pid, sid, signal, open_pidfd);
        }
    }
    sent
}

fn open_pidfd(pid: pid_t) -> io::Result<OwnedFd> {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 { Err(io::Error::last_os_error()) } else { Ok(unsafe { OwnedFd::from_raw_fd(fd as c_int) }) }
}

fn identity(pid: pid_t) -> Option<(pid_t, u64)> {
    let stat = fs::read(format!("/proc/{pid}/stat")).ok()?;
    // comm can contain spaces, parentheses, and non-UTF-8 bytes.
    let end = stat.iter().rposition(|&byte| byte == b')')?;
    let mut fields = str::from_utf8(&stat[end + 1..]).ok()?.split_ascii_whitespace();
    if matches!(fields.next()?, "Z" | "X") {
        return None;
    }
    let sid = fields.nth(2)?.parse().ok()?;
    let start_time = fields.nth(15)?.parse().ok()?;
    Some((sid, start_time))
}

fn signal_member(pid: pid_t, sid: pid_t, signal: c_int, open: impl FnOnce(pid_t) -> io::Result<OwnedFd>) -> bool {
    let Some((member_sid, start_time)) = identity(pid) else { return false };
    if member_sid != sid {
        return false;
    }
    let fd = match open(pid) {
        Ok(fd) => fd,
        Err(error) if matches!(error.raw_os_error(), Some(libc::ENOSYS | libc::EPERM)) => {
            // With no pidfd, re-read the session and process start time immediately before kill.
            return identity(pid) == Some((sid, start_time)) && unsafe { libc::kill(pid, signal) } == 0;
        }
        Err(_) => return false,
    };
    let mut ready = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // Check the session again after pinning the process and skip exited tasks.
    // Sending via the pidfd cannot hit a different process with a recycled PID.
    unsafe {
        libc::getsid(pid) == sid
            && libc::poll(&mut ready, 1, 0) == 0
            && libc::syscall(libc::SYS_pidfd_send_signal, fd.as_raw_fd(), signal, ptr::null::<libc::siginfo_t>(), 0) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::process::ExitStatusExt, process::Command, thread, time::Duration};

    #[test]
    fn pidfd_unavailable_still_signals_only_session_members() {
        for errno in [libc::ENOSYS, libc::EPERM] {
            let mut child = Command::new("sleep").arg("30").spawn().unwrap();
            let pid = child.id() as pid_t;
            let sid = unsafe { libc::getsid(pid) };
            let unavailable = |_| Err(io::Error::from_raw_os_error(errno));
            let wrong_session = signal_member(pid, 0, libc::SIGTERM, unavailable);
            let signalled = signal_member(pid, sid, libc::SIGTERM, unavailable);
            let deadline = Instant::now() + Duration::from_secs(1);
            let status = loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break status;
                }
                if !signalled || Instant::now() >= deadline {
                    let _ = child.kill();
                    break child.wait().unwrap();
                }
                thread::sleep(Duration::from_millis(2));
            };
            assert!(!wrong_session);
            assert!(signalled);
            assert_eq!(status.signal(), Some(libc::SIGTERM));
        }
    }
}
