//! Bounded I/O for the platform clipboard programs.

use std::{
    io::{self, Read},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(super) const TIMEOUT: Duration = Duration::from_millis(220);

pub(super) fn capture(program: &str, args: &[&str], limit: u64, deadline: Instant) -> Option<Vec<u8>> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = Helper::start(command, deadline)?;
    let output = child.0.stdout.take()?;
    let bytes = capture_pipe(output, limit, deadline)?;
    child.finish(deadline).then_some(bytes)
}

#[cfg(target_os = "macos")]
pub(super) fn write(program: &str, bytes: &[u8], deadline: Instant) -> bool {
    let mut command = Command::new(program);
    command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    let Some(mut child) = Helper::start(command, deadline) else { return false };
    let written = child.0.stdin.take().is_some_and(|input| unix::write(input, bytes, deadline).is_ok());
    written && child.finish(deadline)
}

struct Helper(Child, bool);

impl Helper {
    fn start(mut command: Command, deadline: Instant) -> Option<Self> {
        if Instant::now() >= deadline {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        command.spawn().ok().map(|child| Self(child, false))
    }

    fn finish(&mut self, deadline: Instant) -> bool {
        if let Ok(Some(status)) = wait_until(&mut self.0, deadline) {
            self.1 = true;
            status.success()
        } else {
            false
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        if self.1 {
            return;
        }
        #[cfg(unix)]
        if let Ok(pid) = libc::pid_t::try_from(self.0.id()) {
            // The direct child remains unreaped while its process group is signalled.
            unsafe { libc::kill(-pid, libc::SIGKILL) };
        }
        let _ = self.0.kill();
        // A killed process normally reaps immediately. Never wait indefinitely on
        // the input loop if a process remains in an uninterruptible system call.
        if !matches!(wait_until(&mut self.0, Instant::now() + Duration::from_millis(25)), Ok(Some(_))) {
            reap_later(self.0.id());
        }
    }
}

#[cfg(unix)]
fn reap_later(pid: u32) {
    let _ = thread::Builder::new().name("octara-clipboard-reaper".into()).spawn(move || {
        if let Ok(pid) = libc::pid_t::try_from(pid) {
            loop {
                if unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) } >= 0
                    || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted
                {
                    break;
                }
            }
        }
    });
}

#[cfg(windows)]
fn reap_later(_: u32) {
    // Windows does not keep zombies after their process handles are closed.
}

fn wait_until(child: &mut Child, deadline: Instant) -> io::Result<Option<ExitStatus>> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let time = deadline.saturating_duration_since(Instant::now());
        if time.is_zero() {
            return Ok(None);
        }
        thread::sleep(time.min(Duration::from_millis(2)));
    }
}

#[cfg(unix)]
fn capture_pipe(output: std::process::ChildStdout, limit: u64, deadline: Instant) -> Option<Vec<u8>> {
    unix::capture(output, limit, deadline).ok()
}

#[cfg(windows)]
fn capture_pipe(output: std::process::ChildStdout, limit: u64, deadline: Instant) -> Option<Vec<u8>> {
    use std::os::windows::io::AsRawHandle;
    use std::sync::mpsc::sync_channel;
    use windows_sys::Win32::System::IO::CancelSynchronousIo;
    let (send, receive) = sync_channel(1);
    let worker = thread::Builder::new()
        .name("octara-clipboard-read".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            let result = output.take(limit + 1).read_to_end(&mut bytes);
            let _ = send.send(result.ok().filter(|&count| (count as u64) <= limit).map(|_| bytes));
        })
        .ok()?;
    match receive.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(bytes) => bytes,
        Err(_) => {
            let until = Instant::now() + Duration::from_millis(10);
            while !worker.is_finished() && Instant::now() < until {
                unsafe { CancelSynchronousIo(worker.as_raw_handle()) };
                thread::sleep(Duration::from_millis(1));
            }
            None
        }
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::os::fd::{AsRawFd, RawFd};

    fn nonblocking(fd: RawFd) -> io::Result<()> {
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn ready(fd: RawFd, events: i16, deadline: Instant) -> io::Result<()> {
        let mut poll = libc::pollfd { fd, events, revents: 0 };
        loop {
            let time = deadline.saturating_duration_since(Instant::now());
            if time.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let n = unsafe { libc::poll(&mut poll, 1, time.as_nanos().div_ceil(1_000_000) as i32) };
            if n > 0 {
                return Ok(());
            }
            if n < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return Err(io::Error::last_os_error());
            }
        }
    }

    pub(super) fn capture(mut output: std::process::ChildStdout, limit: u64, deadline: Instant) -> io::Result<Vec<u8>> {
        let fd = output.as_raw_fd();
        nonblocking(fd)?;
        let mut bytes = Vec::new();
        let mut chunk = [0; 8192];
        loop {
            ready(fd, libc::POLLIN, deadline)?;
            match output.read(&mut chunk) {
                Ok(0) => return Ok(bytes),
                Ok(n) if (bytes.len() + n) as u64 <= limit => bytes.extend_from_slice(&chunk[..n]),
                Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
                Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
                Err(error) => return Err(error),
            }
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn write(mut input: std::process::ChildStdin, mut bytes: &[u8], deadline: Instant) -> io::Result<()> {
        use std::io::Write;
        let fd = input.as_raw_fd();
        nonblocking(fd)?;
        while !bytes.is_empty() {
            ready(fd, libc::POLLOUT, deadline)?;
            match input.write(bytes) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => bytes = &bytes[n..],
                Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn clipboard_read_reaps_a_stuck_helper_and_caps_output() {
        let start = Instant::now();
        assert_eq!(capture("/bin/sh", &["-c", "sleep 2"], 8, start + Duration::from_millis(40)), None);
        assert!(start.elapsed() < Duration::from_millis(400));
        assert_eq!(capture("/bin/sh", &["-c", "printf 12345"], 4, Instant::now() + TIMEOUT), None);
        assert_eq!(capture("/bin/sh", &["-c", "printf abc"], 4, Instant::now() + TIMEOUT), Some(b"abc".to_vec()));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn clipboard_write_times_out_if_helper_never_drains_stdin() {
        let start = Instant::now();
        assert!(!write("/usr/bin/yes", &vec![0; 1024 * 1024], start + Duration::from_millis(40)));
        assert!(start.elapsed() < Duration::from_millis(400));
    }
}
