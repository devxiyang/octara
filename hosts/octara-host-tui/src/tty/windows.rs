use super::Ready;
#[path = "windows_input.rs"]
mod input;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_FAILED, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::WriteFile;
use windows_sys::Win32::System::Console::*;
use windows_sys::Win32::System::IO::CancelSynchronousIo;
use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject};

static CONTROL: AtomicUsize = AtomicUsize::new(0);
static WAKE: AtomicUsize = AtomicUsize::new(0);
static RESTORED: OnceLock<OwnedHandle> = OnceLock::new();

unsafe extern "system" fn control(event: u32) -> i32 {
    let bit = if matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT) { 1 } else { 2 };
    CONTROL.fetch_or(bit, Ordering::Release);
    let wake = WAKE.load(Ordering::Acquire);
    if wake != 0 {
        // The terminal owns this event until the handler is unregistered.
        unsafe { SetEvent(wake as HANDLE) };
    }
    if bit == 2
        && let Some(restored) = RESTORED.get()
    {
        // Windows waits for this handler before ending the process.
        unsafe { WaitForSingleObject(restored.as_raw_handle(), 3000) };
    }
    1
}

pub(super) struct Raw {
    input: usize,
    output: usize,
    input_mode: u32,
    output_mode: u32,
    input_cp: u32,
    output_cp: u32,
    event: Arc<OwnedHandle>,
    events: Mutex<input::Input>,
}

impl Raw {
    pub fn open() -> io::Result<Self> {
        // Std handles are borrowed from the process. CreateEventW returns an owned handle.
        unsafe {
            let input = GetStdHandle(STD_INPUT_HANDLE);
            let output = GetStdHandle(STD_OUTPUT_HANDLE);
            if input.is_null() || input == INVALID_HANDLE_VALUE || output.is_null() || output == INVALID_HANDLE_VALUE {
                return Err(io::Error::new(io::ErrorKind::NotConnected, "standard input and output must be consoles"));
            }
            let (mut input_mode, mut output_mode) = (0, 0);
            check(GetConsoleMode(input, &mut input_mode))?;
            check(GetConsoleMode(output, &mut output_mode))?;
            let event = CreateEventW(null(), 0, 0, null());
            if event.is_null() {
                return Err(io::Error::last_os_error());
            }
            let wake_event = OwnedHandle::from_raw_handle(event);
            if RESTORED.get().is_none() {
                let restored = CreateEventW(null(), 1, 0, null());
                if restored.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let _ = RESTORED.set(OwnedHandle::from_raw_handle(restored));
            }
            check(ResetEvent(RESTORED.get().expect("installed restore event").as_raw_handle()))?;
            let raw = Self {
                input: input as usize,
                output: output as usize,
                input_mode,
                output_mode,
                input_cp: GetConsoleCP(),
                output_cp: GetConsoleOutputCP(),
                event: Arc::new(wake_event),
                events: Mutex::default(),
            };
            let setup = (|| {
                check(SetConsoleMode(
                    input,
                    ENABLE_VIRTUAL_TERMINAL_INPUT | ENABLE_WINDOW_INPUT | ENABLE_MOUSE_INPUT | ENABLE_EXTENDED_FLAGS,
                ))?;
                check(SetConsoleMode(output, output_mode | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING))?;
                check(SetConsoleCP(65001))?;
                check(SetConsoleOutputCP(65001))?;
                CONTROL.store(0, Ordering::Release);
                WAKE.store(event as usize, Ordering::Release);
                check(SetConsoleCtrlHandler(Some(control), 1))?;
                Ok(())
            })();
            if let Err(error) = setup {
                raw.restore();
                return Err(error);
            }
            Ok(raw)
        }
    }

    pub fn park(&self) -> io::Result<()> {
        // Restore console modes on the borrowed standard handles.
        unsafe {
            check(SetConsoleMode(self.input as HANDLE, self.input_mode))?;
            check(SetConsoleMode(self.output as HANDLE, self.output_mode))?;
            check(SetConsoleCP(self.input_cp))?;
            check(SetConsoleOutputCP(self.output_cp))
        }
    }

    pub fn resume(&self) -> io::Result<()> {
        CONTROL.fetch_and(!1, Ordering::AcqRel);
        // Re-enable VT input/output and UTF-8 on the same console.
        unsafe {
            check(SetConsoleMode(
                self.input as HANDLE,
                ENABLE_VIRTUAL_TERMINAL_INPUT | ENABLE_WINDOW_INPUT | ENABLE_MOUSE_INPUT | ENABLE_EXTENDED_FLAGS,
            ))?;
            check(SetConsoleMode(self.output as HANDLE, self.output_mode | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING))?;
            check(SetConsoleCP(65001))?;
            check(SetConsoleOutputCP(65001))
        }
    }

    pub fn restore(&self) {
        WAKE.store(0, Ordering::Release);
        // Restore the modes and code pages saved during open.
        unsafe {
            SetConsoleMode(self.input as HANDLE, self.input_mode);
            SetConsoleMode(self.output as HANDLE, self.output_mode);
            SetConsoleCP(self.input_cp);
            SetConsoleOutputCP(self.output_cp);
            if let Some(restored) = RESTORED.get() {
                SetEvent(restored.as_raw_handle());
            }
            SetConsoleCtrlHandler(Some(control), 0);
        }
    }

    pub fn size(&self) -> io::Result<(u16, u16)> {
        let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
        // The handle is a console output buffer and info is writable.
        check(unsafe { GetConsoleScreenBufferInfo(self.output as HANDLE, &mut info) })?;
        let rect = info.srWindow;
        Ok((
            (i32::from(rect.Right) - i32::from(rect.Left) + 1).max(1) as u16,
            (i32::from(rect.Bottom) - i32::from(rect.Top) + 1).max(1) as u16,
        ))
    }

    pub fn write(&self, bytes: &[u8]) -> io::Result<()> {
        write_console(self.output, bytes)
    }

    pub fn write_probe(&self, bytes: &[u8], deadline: Instant) -> io::Result<()> {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let bytes = bytes.to_vec();
        let output = self.output;
        let cancelled = Arc::new(AtomicBool::new(false));
        let check = cancelled.clone();
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        let worker = std::thread::Builder::new().name("octara-console-probe".into()).spawn(move || {
            if !check.load(Ordering::Acquire) {
                let _ = send.send(write_console(output, &bytes));
            }
        })?;
        match receive.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(result) => result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                cancelled.store(true, Ordering::Release);
                // The join handle keeps the worker's native handle valid.
                unsafe { CancelSynchronousIo(worker.as_raw_handle()) };
                Err(io::ErrorKind::TimedOut.into())
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(io::Error::other("terminal probe writer stopped")),
        }
    }

    pub fn wake(&self) -> Arc<dyn Fn() + Send + Sync> {
        let event = self.event.clone();
        Arc::new(move || {
            // Retain the event while a runtime worker can still wake it.
            unsafe { SetEvent(event.as_raw_handle()) };
        })
    }

    pub fn read(&self, timeout: Option<Duration>, bytes: &mut [u8]) -> io::Result<Ready> {
        let mut events = self.events.lock().expect("terminal input lock poisoned");
        if !events.bytes.is_empty() {
            let count = bytes.len().min(events.bytes.len());
            bytes[..count].copy_from_slice(&events.bytes[..count]);
            events.bytes.drain(..count);
            return Ok(Ready { count, ..Ready::default() });
        }
        let input = self.input as HANDLE;
        let handles = [input, self.event.as_raw_handle()];
        let timeout = timeout.map_or(INFINITE, |t| t.as_nanos().div_ceil(1_000_000).min(u128::from(INFINITE - 1)) as u32);
        // Wait on the console input and the auto-reset worker wake event.
        let result = unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, timeout) };
        if result == WAIT_FAILED {
            return Err(io::Error::last_os_error());
        }
        let control = CONTROL.swap(0, Ordering::AcqRel);
        let mut ready = Ready { interrupt: control & 1 != 0, closed: control & 2 != 0, ..Ready::default() };
        if result != WAIT_OBJECT_0 {
            return Ok(ready);
        }
        let mut record = INPUT_RECORD::default();
        let mut count = 0;
        // Read each record in order. A byte-oriented read filters out resize
        // records behind a keyboard event.
        check(unsafe { ReadConsoleInputW(input, &mut record, 1, &mut count) })?;
        if count != 0 {
            ready.resize = record.EventType == WINDOW_BUFFER_SIZE_EVENT as u16;
            if record.EventType == MOUSE_EVENT as u16 {
                let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
                // Mouse coordinates are buffer-relative. SGR reports viewport cells.
                if unsafe { GetConsoleScreenBufferInfo(self.output as HANDLE, &mut info) } != 0 {
                    unsafe {
                        let mouse = &mut record.Event.MouseEvent;
                        mouse.dwMousePosition.X = mouse.dwMousePosition.X.saturating_sub(info.srWindow.Left);
                        mouse.dwMousePosition.Y = mouse.dwMousePosition.Y.saturating_sub(info.srWindow.Top);
                    }
                }
            }
            events.record(record);
            ready.count = bytes.len().min(events.bytes.len());
            bytes[..ready.count].copy_from_slice(&events.bytes[..ready.count]);
            events.bytes.drain(..ready.count);
        }
        Ok(ready)
    }
}

fn write_console(output: usize, bytes: &[u8]) -> io::Result<()> {
    super::write_complete(bytes, |bytes| {
        let mut count = 0;
        let len = u32::try_from(bytes.len()).map_err(io::Error::other)?;
        // The visible frame normally takes one synchronous console write.
        check(unsafe { WriteFile(output as HANDLE, bytes.as_ptr(), len, &mut count, null_mut()) })?;
        Ok(count as usize)
    })
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}
