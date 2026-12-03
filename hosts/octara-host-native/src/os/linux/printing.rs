//! Load GTK only when an application requests a print dialog.

use libloading::Library;
use octara_core::model::ask::{PrintDocument, PrintOutcome, ServiceError, ServiceOutcome};
use std::ffi::{CString, c_char, c_int, c_uint, c_void};
use std::ops::Range;
use std::ptr::{self, NonNull};
use std::sync::OnceLock;

type Object = *mut c_void;
type BeginPrint = unsafe extern "C" fn(Object, Object, Object);
type DrawPage = unsafe extern "C" fn(Object, Object, c_int, Object);
type SignalHandler = unsafe extern "C" fn();

const PANGO_SCALE: f64 = 1024.0;

#[repr(C)]
#[derive(Default)]
struct LayoutRect {
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
}

macro_rules! gtk_api {
    ($($name:ident : $ty:ty),+ $(,)?) => {
        struct Gtk {
            $($name: $ty,)+
            _library: Library,
        }

        impl Gtk {
            fn load() -> Result<Self, ServiceError> {
                // SAFETY: Load the system GTK ABI. The handle stays alive while its functions are called.
                unsafe {
                    let library = Library::new("libgtk-3.so.0").map_err(|_| ServiceError::Unavailable)?;
                    Ok(Self {
                        $($name: *library.get(concat!(stringify!($name), "\0").as_bytes()).map_err(|_| ServiceError::Unavailable)?,)+
                        _library: library,
                    })
                }
            }
        }
    };
}

gtk_api! {
    gtk_init_check: unsafe extern "C" fn(Object, Object) -> c_int,
    gtk_print_operation_new: unsafe extern "C" fn() -> Object,
    gtk_print_operation_set_unit: unsafe extern "C" fn(Object, c_int),
    gtk_print_operation_set_job_name: unsafe extern "C" fn(Object, *const c_char),
    gtk_print_operation_set_n_pages: unsafe extern "C" fn(Object, c_int),
    gtk_print_operation_run: unsafe extern "C" fn(Object, c_int, Object, Object) -> c_int,
    gtk_print_context_create_pango_layout: unsafe extern "C" fn(Object) -> Object,
    gtk_print_context_get_width: unsafe extern "C" fn(Object) -> f64,
    gtk_print_context_get_height: unsafe extern "C" fn(Object) -> f64,
    gtk_print_context_get_cairo_context: unsafe extern "C" fn(Object) -> Object,
    g_signal_connect_data: unsafe extern "C" fn(Object, *const c_char, SignalHandler, Object, Object, c_uint) -> std::ffi::c_ulong,
    g_object_unref: unsafe extern "C" fn(Object),
    pango_layout_set_text: unsafe extern "C" fn(Object, *const c_char, c_int),
    pango_layout_set_width: unsafe extern "C" fn(Object, c_int),
    pango_layout_set_wrap: unsafe extern "C" fn(Object, c_int),
    pango_layout_set_font_description: unsafe extern "C" fn(Object, Object),
    pango_font_description_from_string: unsafe extern "C" fn(*const c_char) -> Object,
    pango_font_description_free: unsafe extern "C" fn(Object),
    pango_layout_get_line_count: unsafe extern "C" fn(Object) -> c_int,
    pango_layout_get_line_readonly: unsafe extern "C" fn(Object, c_int) -> Object,
    pango_layout_line_get_extents: unsafe extern "C" fn(Object, *mut LayoutRect, *mut LayoutRect),
    pango_cairo_show_layout_line: unsafe extern "C" fn(Object, Object),
    cairo_move_to: unsafe extern "C" fn(Object, f64, f64),
}

struct Pages<'a> {
    gtk: &'a Gtk,
    text: &'a CString,
    layout: Option<NonNull<c_void>>,
    pages: Vec<Range<c_int>>,
}

impl Drop for Pages<'_> {
    fn drop(&mut self) {
        if let Some(layout) = self.layout {
            // SAFETY: The print context returned one owned layout reference.
            unsafe { (self.gtk.g_object_unref)(layout.as_ptr()) };
        }
    }
}

unsafe extern "C" fn begin_print(operation: Object, context: Object, data: Object) {
    // SAFETY: GTK invokes this synchronously during run with our Pages and live print context.
    unsafe {
        let job = &mut *data.cast::<Pages<'_>>();
        let gtk = job.gtk;
        let Some(layout) = NonNull::new((gtk.gtk_print_context_create_pango_layout)(context)) else { return };
        if let Some(previous) = job.layout.replace(layout) {
            (gtk.g_object_unref)(previous.as_ptr());
        }
        let layout = layout.as_ptr();
        (gtk.pango_layout_set_text)(layout, job.text.as_ptr(), -1);
        (gtk.pango_layout_set_width)(layout, ((gtk.gtk_print_context_get_width)(context) * PANGO_SCALE) as c_int);
        (gtk.pango_layout_set_wrap)(layout, 2); // PANGO_WRAP_WORD_CHAR
        let font = (gtk.pango_font_description_from_string)(c"Sans 12".as_ptr());
        (gtk.pango_layout_set_font_description)(layout, font);
        (gtk.pango_font_description_free)(font);
        let height = (gtk.gtk_print_context_get_height)(context);
        let lines = (gtk.pango_layout_get_line_count)(layout);
        let mut first = 0;
        let mut used = 0.0;
        job.pages.clear();
        for index in 0..lines {
            let line = (gtk.pango_layout_get_line_readonly)(layout, index);
            let mut rect = LayoutRect::default();
            (gtk.pango_layout_line_get_extents)(line, ptr::null_mut(), &mut rect);
            let line_height = f64::from(rect.height) / PANGO_SCALE;
            if index > first && used + line_height > height {
                job.pages.push(first..index);
                first = index;
                used = 0.0;
            }
            used += line_height;
        }
        job.pages.push(first..lines);
        (gtk.gtk_print_operation_set_n_pages)(operation, c_int::try_from(job.pages.len()).unwrap_or(c_int::MAX));
    }
}

unsafe extern "C" fn draw_page(_operation: Object, context: Object, page: c_int, data: Object) {
    // SAFETY: The signal is synchronous. The layout and page ranges were prepared by begin_print.
    unsafe {
        let job = &*data.cast::<Pages<'_>>();
        let (Some(layout), Some(lines)) = (job.layout, job.pages.get(page as usize)) else { return };
        let gtk = job.gtk;
        let cairo = (gtk.gtk_print_context_get_cairo_context)(context);
        let mut y = 0.0;
        for index in lines.clone() {
            let line = (gtk.pango_layout_get_line_readonly)(layout.as_ptr(), index);
            let mut rect = LayoutRect::default();
            (gtk.pango_layout_line_get_extents)(line, ptr::null_mut(), &mut rect);
            (gtk.cairo_move_to)(cairo, 0.0, y - f64::from(rect.y) / PANGO_SCALE);
            (gtk.pango_cairo_show_layout_line)(cairo, line);
            y += f64::from(rect.height) / PANGO_SCALE;
        }
    }
}

pub(super) fn present(document: &PrintDocument) -> ServiceOutcome {
    print(document).map_or_else(ServiceOutcome::Error, ServiceOutcome::Print)
}

fn print(document: &PrintDocument) -> Result<PrintOutcome, ServiceError> {
    static GTK: OnceLock<Result<Gtk, ServiceError>> = OnceLock::new();
    let gtk = GTK.get_or_init(Gtk::load).as_ref().map_err(|error| *error)?;
    let without_nul = |text: &str| CString::new(text.replace('\0', "\u{fffd}")).map_err(|_| ServiceError::Failed);
    let title = without_nul(&document.title)?;
    let text = without_nul(&document.text)?;
    let mut job = Pages { gtk, text: &text, layout: None, pages: Vec::new() };
    // SAFETY: The host calls on the UI thread. GTK's synchronous operation does not retain job after
    // run and the signal handlers use the ABI for the named signals.
    unsafe {
        if (gtk.gtk_init_check)(ptr::null_mut(), ptr::null_mut()) == 0 {
            return Err(ServiceError::Unavailable);
        }
        let operation = (gtk.gtk_print_operation_new)();
        if operation.is_null() {
            return Err(ServiceError::Failed);
        }
        (gtk.gtk_print_operation_set_job_name)(operation, title.as_ptr());
        (gtk.gtk_print_operation_set_unit)(operation, 1); // GTK_UNIT_POINTS
        let data = ptr::from_mut(&mut job).cast();
        (gtk.g_signal_connect_data)(
            operation,
            c"begin-print".as_ptr(),
            std::mem::transmute::<BeginPrint, SignalHandler>(begin_print),
            data,
            ptr::null_mut(),
            0,
        );
        (gtk.g_signal_connect_data)(
            operation,
            c"draw-page".as_ptr(),
            std::mem::transmute::<DrawPage, SignalHandler>(draw_page),
            data,
            ptr::null_mut(),
            0,
        );
        let result = (gtk.gtk_print_operation_run)(operation, 0, ptr::null_mut(), ptr::null_mut()); // GTK_PRINT_OPERATION_ACTION_PRINT_DIALOG
        (gtk.g_object_unref)(operation);
        match result {
            1 => Ok(PrintOutcome::Submitted), // GTK_PRINT_OPERATION_RESULT_APPLY
            2 => Ok(PrintOutcome::Dismissed), // GTK_PRINT_OPERATION_RESULT_CANCEL
            _ => Err(ServiceError::Failed),
        }
    }
}
