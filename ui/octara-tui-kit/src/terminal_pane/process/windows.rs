use super::*;
use std::{
    io::{Read, Write},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::mpsc::RecvTimeoutError,
};
use windows_sys::Win32::System::{
    IO::CancelSynchronousIo,
    JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    },
    Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE},
};

pub(super) struct Group(OwnedHandle);

impl Group {
    pub(super) fn new(child: &dyn Child) -> io::Result<Self> {
        let pid = child.process_id().ok_or(io::ErrorKind::NotFound)?;
        let job = owned(unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) })?;
        let process = owned(unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid) })?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 || unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(job))
    }

    pub(super) fn terminate(self, _: Option<&(dyn MasterPty + Send)>) {
        drop(self.0);
    }
}

fn owned(handle: std::os::windows::io::RawHandle) -> io::Result<OwnedHandle> {
    if handle.is_null() { Err(io::Error::last_os_error()) } else { Ok(unsafe { OwnedHandle::from_raw_handle(handle) }) }
}

pub(super) fn close_master(master: Box<dyn MasterPty + Send>) {
    // ClosePseudoConsole may wait for the console server. Drop it off the UI thread.
    let _ = thread::Builder::new().name("octara-conpty-close".into()).spawn(move || drop(master));
}

pub(super) fn cancel(handle: &JoinHandle<()>) {
    unsafe { CancelSynchronousIo(handle.as_raw_handle()) };
}

pub(super) fn start_io(
    master: &(dyn MasterPty + Send),
    input: InputReceiver<Vec<u8>>,
    viewport: Arc<Mutex<Viewport>>,
    notice: Sender<()>,
    workers: &mut Workers,
) -> io::Result<()> {
    let mut output = master.try_clone_reader().map_err(io::Error::other)?;
    let mut writer = master.take_writer().map_err(io::Error::other)?;
    workers.spawn("octara-pty-input", move |stop| {
        while !stop.load(Ordering::Acquire) {
            match input.recv_timeout(Duration::from_millis(10)) {
                Ok(chunk) if !stop.load(Ordering::Acquire) => {
                    if writer.write_all(&chunk).is_err() {
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                _ => break,
            }
        }
    })?;
    workers.spawn("octara-pty-output", move |stop| {
        let mut buffer = [0; 8192];
        while !stop.load(Ordering::Acquire) {
            match output.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => update_output(&viewport, &notice, &buffer[..count]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    })
}
