#![cfg(unix)]

use octara::prelude::*;
use octara::tui::{BlockedReason, ProgramStatus, TuiProcessHandoffKey, TuiProgramStatusKey};
use octara_host_tui::{TuiOptions, run};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::fd::{AsRawFd, FromRawFd},
    process::Command,
    ptr, thread,
    time::{Duration, Instant},
};

const CHILD: &str = "OCTARA_PROGRAM_STATUS_TEST_CHILD";
const WORKING: &[u8] = b"\x1b]7501;state=working\x07";
const IDLE: &[u8] = b"\x1b]7501;state=idle\x07";
const BLOCKED: &[u8] = b"\x1b]7501;state=blocked:kind=permission:msg=SGk=\x07";
const HANDOFF: &[u8] = b"STATUS TEST HANDOFF";

#[test]
fn status_host_fixture() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    run(TuiOptions::default(), |build| {
        let status = build.env_key::<TuiProgramStatusKey>().unwrap();
        status.set_status(ProgramStatus::Working, None);
        let handoff = build.env_key::<TuiProcessHandoffKey>().unwrap();
        assert!(handoff.request(Box::new(move || {
            io::stdout().write_all(HANDOFF).unwrap();
            io::stdout().flush().unwrap();
            status.set_status(ProgramStatus::Blocked(BlockedReason::Permission), Some("H\x1bi\n"));
        })));
        text("Status fixture")
    })
    .unwrap();
}

#[test]
fn host_reports_and_resets_status_on_a_real_pty() {
    let (mut master_fd, mut slave_fd) = (-1, -1);
    let size = libc::winsize { ws_row: 24, ws_col: 80, ws_xpixel: 0, ws_ypixel: 0 };
    assert_eq!(unsafe { libc::openpty(&mut master_fd, &mut slave_fd, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) }, 0);
    // openpty initialized both descriptors.
    let (mut master, slave) = unsafe { (File::from_raw_fd(master_fd), File::from_raw_fd(slave_fd)) };
    assert_eq!(unsafe { libc::ioctl(slave.as_raw_fd(), libc::TIOCSWINSZ, &size) }, 0);
    assert_ne!(unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) }, -1);
    assert_ne!(unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) }, -1);
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "status_host_fixture", "--nocapture"])
        .env(CHILD, "1")
        .env("TERM", "xterm-256color")
        .env_remove("TMUX")
        .env_remove("STY")
        .stdin(slave.try_clone().unwrap())
        .stdout(slave.try_clone().unwrap())
        .stderr(slave)
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut output = Vec::new();
    let mut interrupted = false;
    let mut buffer = [0; 4096];
    let exit = loop {
        match master.read(&mut buffer) {
            Ok(count) => output.extend_from_slice(&buffer[..count]),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock || error.raw_os_error() == Some(libc::EIO) => {}
            Err(error) => panic!("{error}"),
        }
        if !interrupted && output.windows(BLOCKED.len()).any(|bytes| bytes == BLOCKED) {
            master.write_all(b"\x03").unwrap();
            interrupted = true;
        }
        if let Some(exit) = child.try_wait().unwrap() {
            // Drain any output written between the last read and child exit.
            let _ = master.read_to_end(&mut output);
            break exit;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("host timed out with output {:?}", String::from_utf8_lossy(&output));
        }
        thread::sleep(Duration::from_millis(4));
    };
    assert!(exit.success(), "{:?}", String::from_utf8_lossy(&output));
    let mut remaining = output.as_slice();
    for sequence in [WORKING, IDLE, HANDOFF, BLOCKED, IDLE] {
        let offset = remaining.windows(sequence.len()).position(|bytes| bytes == sequence);
        let offset = offset.unwrap_or_else(|| panic!("missing {sequence:?} in {:?}", String::from_utf8_lossy(remaining)));
        remaining = &remaining[offset + sequence.len()..];
    }
}
