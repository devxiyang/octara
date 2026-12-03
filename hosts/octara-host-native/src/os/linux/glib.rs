//! Drive already linked GLib-based native views alongside the X11 host.

use libloading::os::unix::{Library, RTLD_LAZY};
use std::ffi::{c_int, c_uint, c_ushort, c_void};
use std::os::fd::RawFd;
use std::time::Instant;

type Context = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct PollFd {
    fd: c_int,
    events: c_ushort,
    revents: c_ushort,
}

macro_rules! glib_api {
    ($($name:ident : $ty:ty),+ $(,)?) => {
        pub(super) struct MainContext {
            $($name: $ty,)+
            _library: Library,
            fds: Vec<PollFd>,
        }

        impl MainContext {
            pub(super) fn already_linked() -> Option<Self> {
                const RTLD_NOLOAD: c_int = 4;
                // SAFETY: Only bind a GLib library already loaded by an optional native module.
                // It remains loaded while we hold the ABI symbols and call them.
                unsafe {
                    let library = Library::open(Some("libglib-2.0.so.0"), RTLD_LAZY | RTLD_NOLOAD).ok()?;
                    Some(Self {
                        $($name: *library.get(concat!(stringify!($name), "\0").as_bytes()).ok()?,)+
                        _library: library,
                        fds: Vec::new(),
                    })
                }
            }
        }
    };
}

glib_api! {
    g_main_context_default: unsafe extern "C" fn() -> Context,
    g_main_context_acquire: unsafe extern "C" fn(Context) -> c_int,
    g_main_context_release: unsafe extern "C" fn(Context),
    g_main_context_prepare: unsafe extern "C" fn(Context, *mut c_int) -> c_int,
    g_main_context_query: unsafe extern "C" fn(Context, c_int, *mut c_int, *mut PollFd, c_int) -> c_int,
    g_main_context_check: unsafe extern "C" fn(Context, c_int, *mut PollFd, c_int) -> c_int,
    g_main_context_dispatch: unsafe extern "C" fn(Context),
    g_poll: unsafe extern "C" fn(*mut PollFd, c_uint, c_int) -> c_int,
}

impl MainContext {
    /// Return false when another thread owns the default context and the host should poll normally.
    pub(super) fn wait(&mut self, native: [RawFd; 2], deadline: Option<Instant>) -> std::io::Result<bool> {
        // SAFETY: Only the owning UI thread dispatches the default context. The acquire releases
        // after dispatch and all arrays are valid for the lengths passed to GLib.
        unsafe {
            let context = (self.g_main_context_default)();
            if (self.g_main_context_acquire)(context) == 0 {
                return Ok(false);
            }
            let result = self.poll(context, native, deadline);
            (self.g_main_context_release)(context);
            result.map(|()| true)
        }
    }

    unsafe fn poll(&mut self, context: Context, native: [RawFd; 2], deadline: Option<Instant>) -> std::io::Result<()> {
        // SAFETY: The context is acquired by wait. Query reports how many descriptors were written
        // or how many are needed, so no descriptor is read before it fits the buffer.
        unsafe {
            let mut priority = 0;
            let ready = (self.g_main_context_prepare)(context, &mut priority) != 0;
            let mut timeout = -1;
            let count = loop {
                let count =
                    (self.g_main_context_query)(context, priority, &mut timeout, self.fds.as_mut_ptr(), self.fds.len() as c_int) as usize;
                if count <= self.fds.len() {
                    self.fds.truncate(count);
                    break count;
                }
                self.fds.resize(count, PollFd::default());
            };
            let host_timeout = deadline.map(|at| {
                let micros = at.saturating_duration_since(Instant::now()).as_micros();
                c_int::try_from(micros.div_ceil(1000)).unwrap_or(c_int::MAX)
            });
            let delay = if ready { 0 } else { host_timeout.into_iter().chain((timeout >= 0).then_some(timeout)).min().unwrap_or(-1) };
            self.fds.extend(native.map(|fd| PollFd { fd, events: 1, revents: 0 })); // G_IO_IN
            if (self.g_poll)(self.fds.as_mut_ptr(), self.fds.len() as c_uint, delay) < 0 {
                let error = std::io::Error::last_os_error();
                return if error.kind() == std::io::ErrorKind::Interrupted { Ok(()) } else { Err(error) };
            }
            if (self.g_main_context_check)(context, priority, self.fds.as_mut_ptr(), count as c_int) != 0 {
                (self.g_main_context_dispatch)(context);
            }
            self.fds.truncate(count);
            Ok(())
        }
    }
}
