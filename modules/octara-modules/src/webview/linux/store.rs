use crate::webview::{CookieId, WebViewCookie, WebViewEvent, WebViewProfile, WebsiteDataKind, emit};
use libloading::Library;
use octara::module::{ModuleError, NativeViewEmitter};
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fmt::Write;
use std::path::PathBuf;
use std::ptr;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use webkit2gtk::glib::prelude::*;
use webkit2gtk::glib::translate::{FromGlibPtrContainer, ToGlibPtr, from_glib_full};
use webkit2gtk::{
    CookieManager, CookieManagerExt, CookiePersistentStorage, WebContext, WebContextExt, WebsiteDataManager, WebsiteDataManagerExtManual,
    WebsiteDataTypes, ffi, gio, glib,
};

thread_local! {
    static CONTEXTS: Cell<BTreeMap<String, glib::WeakRef<WebContext>>> = const { Cell::new(BTreeMap::new()) };
}

pub(super) fn open(profile: &WebViewProfile) -> Result<WebContext, ModuleError> {
    let name = match profile {
        WebViewProfile::Ephemeral => return Ok(WebContext::new_ephemeral()),
        WebViewProfile::Default => "default".to_owned(),
        WebViewProfile::Persistent(name) => hash_key(name.as_bytes()),
    };
    let mut contexts = CONTEXTS.take();
    let existing = contexts.get(&name).and_then(glib::WeakRef::upgrade);
    contexts.retain(|_, context| context.upgrade().is_some());
    let result = existing.map_or_else(|| persistent(&name), Ok);
    if let Ok(context) = &result {
        contexts.insert(name, context.downgrade());
    }
    CONTEXTS.set(contexts);
    result
}

fn hash_key(key: &[u8]) -> String {
    let mut encoded = String::with_capacity(64);
    for byte in Sha256::digest(key) {
        write!(encoded, "{byte:02x}").expect("writing to String is infallible");
    }
    encoded
}

fn persistent(name: &str) -> Result<WebContext, ModuleError> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let application = std::env::var_os("OCTARA_LINUX_APPLICATION_ID")
        .filter(|id| !id.is_empty())
        .or_else(|| std::env::current_exe().ok().map(PathBuf::into_os_string))
        .ok_or(ModuleError::Unavailable)?;
    let application = hash_key(application.as_encoded_bytes());
    let directory = |var, relative| {
        std::env::var_os(var)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| home.as_ref().map(|home| home.join(relative)))
            .map(|base| base.join("octara/webview").join(&application).join(name))
            .ok_or(ModuleError::Unavailable)
    };
    // WebKit consumes UTF-8 filenames. Validate before creating dirs or passing GLib strings.
    let data = directory("XDG_DATA_HOME", ".local/share")?;
    let cache = directory("XDG_CACHE_HOME", ".cache")?;
    let sqlite = data.join("cookies.sqlite");
    let path_text = |path: PathBuf| path.into_os_string().into_string().map_err(|_| ModuleError::Unavailable);
    let (data, cache, sqlite) = (path_text(data)?, path_text(cache)?, path_text(sqlite)?);
    std::fs::create_dir_all(&data)
        .and_then(|()| std::fs::create_dir_all(&cache))
        .map_err(|_| ModuleError::Failed("cannot create the website profile directories".into()))?;
    let manager = WebsiteDataManager::builder().base_data_directory(data).base_cache_directory(cache).build();
    let context = WebContext::with_website_data_manager(&manager);
    context.cookie_manager().ok_or(ModuleError::Unavailable)?.set_persistent_storage(&sqlite, CookiePersistentStorage::Sqlite);
    Ok(context)
}

pub(super) fn clear(
    context: &WebContext,
    kinds: Vec<WebsiteDataKind>,
    since: Option<SystemTime>,
    cancellable: &gio::Cancellable,
    emitter: &NativeViewEmitter,
) -> Result<(), ModuleError> {
    if kinds.is_empty() {
        emit(emitter, WebViewEvent::DataCleared { kinds });
        return Ok(());
    }
    let types = kinds.iter().fold(WebsiteDataTypes::empty(), |types, kind| {
        types
            | match kind {
                WebsiteDataKind::Cookies => WebsiteDataTypes::COOKIES,
                WebsiteDataKind::Cache => WebsiteDataTypes::MEMORY_CACHE | WebsiteDataTypes::DISK_CACHE | WebsiteDataTypes::DOM_CACHE,
                WebsiteDataKind::LocalStorage => WebsiteDataTypes::LOCAL_STORAGE | WebsiteDataTypes::SESSION_STORAGE,
                WebsiteDataKind::IndexedDb => WebsiteDataTypes::INDEXEDDB_DATABASES,
            }
    });
    // A zero timespan means all data. Future and sub-microsecond limits clear nothing.
    let timespan = if let Some(since) = since {
        let micros = SystemTime::now().duration_since(since).unwrap_or_default().as_micros();
        if micros == 0 {
            emit(emitter, WebViewEvent::DataCleared { kinds });
            return Ok(());
        }
        // WebKitGTK ignores cookies for nonzero timespans. Report the unsupported
        // operation before changing any of the requested data kinds.
        if types.contains(WebsiteDataTypes::COOKIES) {
            return Err(ModuleError::Unavailable);
        }
        i64::try_from(micros).unwrap_or(i64::MAX)
    } else {
        0
    };
    let manager = context.website_data_manager().ok_or(ModuleError::Unavailable)?;
    let emitter = emitter.clone();
    manager.clear(types, glib::TimeSpan(timespan), Some(cancellable), move |result| {
        finish(&emitter, "clear_data", result.map(|()| WebViewEvent::DataCleared { kinds }));
    });
    Ok(())
}

fn finish(emitter: &NativeViewEmitter, command: &'static str, result: Result<WebViewEvent, glib::Error>) {
    emit(
        emitter,
        result.unwrap_or_else(|_| WebViewEvent::CommandFailed {
            command,
            error: ModuleError::Failed("WebKit website data request failed".into()),
        }),
    );
}

pub(super) fn get(context: &WebContext, cancel: &gio::Cancellable, emitter: &NativeViewEmitter) -> Result<(), ModuleError> {
    let manager = context.cookie_manager().ok_or(ModuleError::Unavailable)?;
    let emitter = emitter.clone();
    all_cookies(&manager, cancel, move |result| {
        finish(&emitter, "get_cookies", result.map(|cookies| WebViewEvent::Cookies(cookies.into_iter().filter_map(cookie).collect())));
    })
}

pub(super) fn set(
    context: &WebContext,
    cookie: WebViewCookie,
    cancel: &gio::Cancellable,
    emitter: &NativeViewEmitter,
) -> Result<(), ModuleError> {
    cookie.validate()?;
    let id = cookie.id;
    let mut native = soup::Cookie::new(&id.name, &cookie.value, &id.domain.to_ascii_lowercase(), &id.path, -1);
    native.set_http_only(cookie.http_only);
    native.set_secure(cookie.secure);
    if let Some(expiry) = cookie.expires {
        let elapsed = expiry
            .duration_since(UNIX_EPOCH)
            .map_or_else(|error| -(error.duration().as_secs() as i128), |duration| duration.as_secs() as i128);
        let elapsed = i64::try_from(elapsed)
            .ok()
            .and_then(|seconds| glib::DateTime::from_unix_utc(seconds).ok())
            .ok_or_else(|| ModuleError::InvalidArgs("cookie expiry is outside the supported date range".into()))?;
        native.set_expires(&elapsed);
    }
    let manager = context.cookie_manager().ok_or(ModuleError::Unavailable)?;
    let emitter = emitter.clone();
    manager.add_cookie(&mut native, Some(cancel), move |result| {
        finish(&emitter, "set_cookie", result.map(|()| WebViewEvent::CookieChanged));
    });
    Ok(())
}

pub(super) fn delete(
    context: &WebContext,
    mut id: CookieId,
    cancel: &gio::Cancellable,
    emitter: &NativeViewEmitter,
) -> Result<(), ModuleError> {
    id.validate()?;
    id.domain.make_ascii_lowercase();
    let manager = context.cookie_manager().ok_or(ModuleError::Unavailable)?;
    let cookies = manager.clone();
    let cancel_request = cancel.clone();
    let emitter = emitter.clone();
    all_cookies(&manager, cancel, move |result| match result {
        Ok(mut all) => {
            let matched = all.iter_mut().find_map(|cookie| {
                let matches = cookie.name().as_deref() == Some(&id.name)
                    && cookie.domain().as_deref() == Some(&id.domain)
                    && cookie.path().as_deref() == Some(&id.path);
                matches.then_some(cookie)
            });
            if let Some(cookie) = matched {
                cookies.delete_cookie(cookie, Some(&cancel_request), move |result| {
                    finish(&emitter, "delete_cookie", result.map(|()| WebViewEvent::CookieChanged));
                });
            } else {
                emit(&emitter, WebViewEvent::CookieChanged);
            }
        }
        Err(error) => finish(&emitter, "delete_cookie", Err(error)),
    })
}

fn cookie(mut value: soup::Cookie) -> Option<WebViewCookie> {
    let id = CookieId { name: value.name()?.into(), domain: value.domain()?.into(), path: value.path()?.into() };
    let expires = value.expires().and_then(|time| {
        let seconds = time.to_unix();
        let duration = Duration::from_secs(seconds.unsigned_abs());
        if seconds < 0 { UNIX_EPOCH.checked_sub(duration) } else { UNIX_EPOCH.checked_add(duration) }
    });
    Some(WebViewCookie { id, value: value.value()?.into(), secure: value.is_secure(), http_only: value.is_http_only(), expires })
}

// The current Rust WebKitGTK bindings stop at 2.40. Full cookie enumeration
// requires 2.42, as querying a URL omits cookies for other paths and domains.
type Callback = Box<dyn FnOnce(Result<Vec<soup::Cookie>, glib::Error>)>;
type Get = unsafe extern "C" fn(*mut ffi::WebKitCookieManager, *mut gio::ffi::GCancellable, gio::ffi::GAsyncReadyCallback, *mut c_void);
type Finish =
    unsafe extern "C" fn(*mut ffi::WebKitCookieManager, *mut gio::ffi::GAsyncResult, *mut *mut glib::ffi::GError) -> *mut glib::ffi::GList;

struct CookieApi {
    get: Get,
    finish: Finish,
    _library: Library,
}

static API: OnceLock<Result<CookieApi, ModuleError>> = OnceLock::new();

fn api() -> Result<&'static CookieApi, ModuleError> {
    API.get_or_init(|| {
        // SAFETY: WebKitGTK is already linked by this module and both symbols use its C ABI.
        unsafe {
            let library = Library::new("libwebkit2gtk-4.1.so.0").map_err(|_| ModuleError::Unavailable)?;
            Ok(CookieApi {
                get: *library.get(b"webkit_cookie_manager_get_all_cookies\0").map_err(|_| ModuleError::Unavailable)?,
                finish: *library.get(b"webkit_cookie_manager_get_all_cookies_finish\0").map_err(|_| ModuleError::Unavailable)?,
                _library: library,
            })
        }
    })
    .as_ref()
    .map_err(Clone::clone)
}

fn all_cookies(
    manager: &CookieManager,
    cancel: &gio::Cancellable,
    callback: impl FnOnce(Result<Vec<soup::Cookie>, glib::Error>) + 'static,
) -> Result<(), ModuleError> {
    let api = api()?;
    let callback: Callback = Box::new(callback);
    let data = Box::into_raw(Box::new((api.finish, callback))).cast();
    // SAFETY: The callback owns the boxed state and WebKit invokes it once on the UI context.
    unsafe { (api.get)(manager.to_glib_none().0, cancel.to_glib_none().0, Some(all_cookies_ready), data) };
    Ok(())
}

unsafe extern "C" fn all_cookies_ready(manager: *mut glib::gobject_ffi::GObject, result: *mut gio::ffi::GAsyncResult, data: *mut c_void) {
    // SAFETY: The completion transfers ownership of the list and of the boxed callback.
    unsafe {
        let (finish, callback) = *Box::from_raw(data.cast::<(Finish, Callback)>());
        let mut error = ptr::null_mut();
        let cookies = finish(manager.cast(), result, &mut error);
        if error.is_null() {
            callback(Ok(FromGlibPtrContainer::from_glib_full(cookies)));
        } else {
            callback(Err(from_glib_full(error)));
        }
    }
}
