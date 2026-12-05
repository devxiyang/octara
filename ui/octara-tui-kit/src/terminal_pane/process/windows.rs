use super::*;
use std::{
    env,
    ffi::OsStr,
    fs::File,
    io::{Read, Write},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
    sync::mpsc::RecvTimeoutError,
};
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole},
        IO::CancelSynchronousIo,
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectExtendedLimitInformation, SetInformationJobObject,
        },
        Pipes::CreatePipe,
        Threading::{
            CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
            INFINITE, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
            PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
            WaitForSingleObject,
        },
    },
};

pub(super) struct Process {
    handle: OwnedHandle,
    job: Option<OwnedHandle>,
}

impl Process {
    pub(super) fn terminate(&mut self, _: Option<&Master>) {
        drop(self.job.take());
    }

    pub(super) fn try_reap(&mut self) -> io::Result<bool> {
        match unsafe { WaitForSingleObject(self.handle.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            WAIT_FAILED => Err(io::Error::last_os_error()),
            _ => Err(io::Error::other("unexpected ConPTY wait result")),
        }
    }

    pub(super) fn reap(&mut self) {
        unsafe { WaitForSingleObject(self.handle.as_raw_handle(), INFINITE) };
    }
}

pub(super) struct Master {
    // If the close worker cannot start, drop the pipes before ClosePseudoConsole.
    // The caller has already closed the job and cancelled the I/O workers.
    readable: File,
    writable: Option<File>,
    console: Console,
}

struct Console(HPCON);

impl Drop for Console {
    fn drop(&mut self) {
        unsafe { ClosePseudoConsole(self.0) };
    }
}

pub(super) fn spawn(options: &TerminalPaneOptions, rows: u16, columns: u16) -> io::Result<(Master, Process)> {
    let (console_input, writable) = pipe()?;
    let (readable, console_output) = pipe()?;
    let mut handle = 0;
    check_hresult(unsafe {
        CreatePseudoConsole(coordinates(rows, columns), console_input.as_raw_handle(), console_output.as_raw_handle(), 0, &mut handle)
    })?;
    drop((console_input, console_output));

    let master = Master { console: Console(handle), readable, writable: Some(writable) };
    match spawn_in_console(options, &master.console) {
        Ok(process) => Ok((master, process)),
        Err(error) => {
            close_master(master);
            Err(error)
        }
    }
}

fn spawn_in_console(options: &TerminalPaneOptions, console: &Console) -> io::Result<Process> {
    let job = job()?;
    let mut attributes = Attributes::new(console)?;
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
    startup.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
    startup.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
    startup.lpAttributeList = attributes.as_mut_ptr();
    let mut info = PROCESS_INFORMATION::default();

    let shell = env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into());
    let (program, args) = options.command.split_first().map_or((shell.as_os_str(), &[][..]), |(program, args)| (program.as_os_str(), args));
    let executable = executable(program);
    let mut command = Vec::new();
    push_argument(&mut command, executable.as_os_str())?;
    for arg in args {
        command.push(b' ' as u16);
        push_argument(&mut command, arg)?;
    }
    command.push(0);
    let executable = wide(executable.as_os_str())?;
    let home = env::var_os("USERPROFILE");
    let directory = options
        .working_directory
        .as_deref()
        .filter(|path| path.is_dir())
        .or_else(|| home.as_deref().map(Path::new).filter(|path| path.is_dir()))
        .map(|path| wide(std::path::absolute(path)?.as_os_str()))
        .transpose()?;
    let environment = environment();

    check(unsafe {
        CreateProcessW(
            executable.as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED,
            environment.as_ptr().cast(),
            directory.as_ref().map_or(null(), |dir| dir.as_ptr()),
            &raw const startup.StartupInfo,
            &mut info,
        )
    })?;
    // Both handles were initialized by CreateProcessW on success.
    let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
    let thread = unsafe { OwnedHandle::from_raw_handle(info.hThread) };
    if let Err(error) = check(unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) }) {
        unsafe { TerminateProcess(process.as_raw_handle(), 1) };
        return Err(error);
    }
    if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
        return Err(io::Error::last_os_error()); // Dropping the job kills the suspended process.
    }
    Ok(Process { handle: process, job: Some(job) })
}

fn job() -> io::Result<OwnedHandle> {
    let handle = unsafe { CreateJobObjectW(null(), null()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    check(unsafe {
        SetInformationJobObject(job.as_raw_handle(), JobObjectExtendedLimitInformation, (&raw const info).cast(), size_of_val(&info) as u32)
    })?;
    Ok(job)
}

struct Attributes(Vec<usize>);

impl Attributes {
    fn new(console: &Console) -> io::Result<Self> {
        let mut bytes = 0;
        unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes) };
        let mut storage = vec![0_usize; bytes.div_ceil(size_of::<usize>())];
        check(unsafe { InitializeProcThreadAttributeList(storage.as_mut_ptr().cast(), 1, 0, &mut bytes) })?;
        let mut list = Self(storage);
        check(unsafe {
            UpdateProcThreadAttribute(
                list.as_mut_ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                console.0 as _,
                size_of::<HPCON>(),
                null_mut(),
                null(),
            )
        })?;
        Ok(list)
    }

    fn as_mut_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.as_mut_ptr()) };
    }
}

fn executable(program: &OsStr) -> std::path::PathBuf {
    let program = Path::new(program);
    if program.components().count() == 1
        && let Some(path) = env::var_os("PATH")
    {
        let extensions = env::var("PATHEXT").unwrap_or_else(|_| ".EXE".into());
        for directory in env::split_paths(&path) {
            let candidate = directory.join(program);
            if candidate.is_file() {
                return candidate;
            }
            if candidate.extension().is_none() {
                for extension in extensions.split(';').filter_map(|part| part.strip_prefix('.')) {
                    let with_extension = candidate.with_extension(extension);
                    if with_extension.is_file() {
                        return with_extension;
                    }
                }
            }
        }
    }
    program.to_owned()
}

fn wide(value: &OsStr) -> io::Result<Vec<u16>> {
    let mut wide: Vec<_> = value.encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    wide.push(0);
    Ok(wide)
}

fn push_argument(command: &mut Vec<u16>, arg: &OsStr) -> io::Result<()> {
    const QUOTE: u16 = b'"' as u16;
    const SLASH: u16 = b'\\' as u16;
    if arg.encode_wide().any(|ch| ch == 0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if !arg.is_empty() && !arg.encode_wide().any(|ch| matches!(ch, 9..=13 | 32 | QUOTE)) {
        command.extend(arg.encode_wide());
        return Ok(());
    }
    command.push(QUOTE);
    let mut slashes = 0;
    for ch in arg.encode_wide() {
        match ch {
            SLASH => {
                slashes += 1;
                continue;
            }
            QUOTE => command.extend(std::iter::repeat_n(SLASH, slashes + 1)),
            _ => {}
        }
        command.extend(std::iter::repeat_n(SLASH, slashes));
        slashes = 0;
        command.push(ch);
    }
    command.extend(std::iter::repeat_n(SLASH, slashes * 2));
    command.push(QUOTE);
    Ok(())
}

fn environment() -> Vec<u16> {
    let values = [("TERM", "xterm-256color"), ("COLORTERM", "truecolor")];
    let mut variables: Vec<_> = env::vars_os().filter(|(key, _)| !values.iter().any(|(name, _)| key.eq_ignore_ascii_case(name))).collect();
    variables.extend(values.map(|(key, value)| (key.into(), value.into())));
    variables.sort_by_cached_key(|(key, _)| key.to_string_lossy().to_uppercase());
    let mut block = Vec::new();
    for (key, value) in variables {
        block.extend(key.encode_wide());
        block.push(b'=' as u16);
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

fn pipe() -> io::Result<(File, File)> {
    let (mut reader, mut writer): (HANDLE, HANDLE) = (null_mut(), null_mut());
    check(unsafe { CreatePipe(&mut reader, &mut writer, null(), 0) })?;
    Ok((unsafe { File::from_raw_handle(reader) }, unsafe { File::from_raw_handle(writer) }))
}

fn check(result: i32) -> io::Result<()> {
    if result == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn check_hresult(result: i32) -> io::Result<()> {
    if result < 0 { Err(io::Error::other(format!("ConPTY HRESULT {result:#x}"))) } else { Ok(()) }
}

fn coordinates(rows: u16, columns: u16) -> COORD {
    COORD { X: columns as i16, Y: rows as i16 }
}

pub(super) fn resize(master: &Master, rows: u16, columns: u16) -> io::Result<()> {
    check_hresult(unsafe { ResizePseudoConsole(master.console.0, coordinates(rows, columns)) })
}

pub(super) fn close_master(master: Master) {
    // ClosePseudoConsole can wait for console output to drain.
    let _ = thread::Builder::new().name("octara-conpty-close".into()).spawn(move || {
        let Master { console, mut readable, writable } = master;
        drop(writable);
        thread::scope(|scope| {
            scope.spawn(move || {
                let _ = io::copy(&mut readable, &mut io::sink());
            });
            drop(console);
        });
    });
}

pub(super) fn cancel(handle: &JoinHandle<()>) {
    unsafe { CancelSynchronousIo(handle.as_raw_handle()) };
}

pub(super) fn start_io(
    master: &mut Master,
    input: InputReceiver<Vec<u8>>,
    viewport: Arc<Mutex<Viewport>>,
    notice: Sender<()>,
    workers: &mut Workers,
) -> io::Result<()> {
    let mut output = master.readable.try_clone()?;
    let mut writer = master.writable.take().ok_or(io::ErrorKind::BrokenPipe)?;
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
