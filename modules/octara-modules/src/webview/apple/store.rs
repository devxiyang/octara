use super::Events;
use crate::webview::{CookieId, WebViewCookie, WebViewEvent, WebViewProfile, WebsiteDataKind};
use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_foundation::{
    NSArray, NSDate, NSHTTPCookie, NSHTTPCookieDomain, NSHTTPCookieExpires, NSHTTPCookieName, NSHTTPCookiePath, NSHTTPCookieSecure,
    NSHTTPCookieValue, NSMutableDictionary, NSSet, NSString, NSUUID, ns_string,
};
use objc2_web_kit::{
    WKWebsiteDataStore, WKWebsiteDataTypeCookies, WKWebsiteDataTypeDiskCache, WKWebsiteDataTypeIndexedDBDatabases,
    WKWebsiteDataTypeLocalStorage, WKWebsiteDataTypeMemoryCache,
};
use octara::module::ModuleError;
use sha2::{Digest, Sha256};
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(super) fn open(mtm: MainThreadMarker, profile: &WebViewProfile) -> Retained<WKWebsiteDataStore> {
    // SAFETY: Data stores are configured on WebKit's main thread.
    unsafe {
        match profile {
            WebViewProfile::Default => WKWebsiteDataStore::defaultDataStore(mtm),
            WebViewProfile::Ephemeral => WKWebsiteDataStore::nonPersistentDataStore(mtm),
            WebViewProfile::Persistent(name) => WKWebsiteDataStore::dataStoreForIdentifier(&identifier(name), mtm),
        }
    }
}

fn identifier(name: &str) -> Retained<NSUUID> {
    let mut hash = Sha256::new();
    hash.update(b"octara.webview.profile\0");
    hash.update(name.as_bytes());
    let digest = hash.finalize();
    let mut bytes: [u8; 16] = digest[..16].try_into().expect("digest supplies a UUID");
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let mut text = String::with_capacity(36);
    for (index, byte) in bytes.into_iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            text.push('-');
        }
        use std::fmt::Write as _;
        write!(text, "{byte:02x}").expect("format into a String");
    }
    NSUUID::initWithUUIDString(MainThreadMarker::new().expect("WebKit thread").alloc(), &NSString::from_str(&text)).expect("generated UUID")
}

pub(super) fn clear(store: &WKWebsiteDataStore, events: Arc<Events>, mut kinds: Vec<WebsiteDataKind>, since: Option<SystemTime>) {
    kinds.sort_unstable();
    kinds.dedup();
    if kinds.is_empty() {
        events.send(WebViewEvent::DataCleared { kinds });
        return;
    }
    // SAFETY: These strings are immutable WebKit constants.
    let mut types = Vec::with_capacity(kinds.len() + 1);
    for kind in &kinds {
        // SAFETY: These strings are immutable WebKit constants.
        unsafe {
            match kind {
                WebsiteDataKind::Cookies => types.push(WKWebsiteDataTypeCookies),
                WebsiteDataKind::Cache => types.extend([WKWebsiteDataTypeDiskCache, WKWebsiteDataTypeMemoryCache]),
                WebsiteDataKind::LocalStorage => types.push(WKWebsiteDataTypeLocalStorage),
                WebsiteDataKind::IndexedDb => types.push(WKWebsiteDataTypeIndexedDBDatabases),
            }
        }
    }
    let date = since.map_or_else(NSDate::distantPast, date);
    let done = RcBlock::new(move || events.send(WebViewEvent::DataCleared { kinds: kinds.clone() }));
    // SAFETY: The store is used on the main thread. WebKit copies the block.
    unsafe { store.removeDataOfTypes_modifiedSince_completionHandler(&NSSet::from_slice(&types), &date, &done) };
}

pub(super) fn get_cookies(store: &WKWebsiteDataStore, events: Arc<Events>) {
    let done = RcBlock::new(move |cookies: NonNull<NSArray<NSHTTPCookie>>| {
        // SAFETY: The cookie array is held by WebKit for the duration of the callback.
        let mut cookies: Vec<_> = unsafe { cookies.as_ref() }.iter().map(|cookie| decode(&cookie)).collect();
        cookies.sort_by(|left, right| left.id.cmp(&right.id));
        events.send(WebViewEvent::Cookies(cookies));
    });
    // SAFETY: The store is used on the main thread. WebKit copies the block.
    unsafe { store.httpCookieStore().getAllCookies(&done) };
}

pub(super) fn set_cookie(store: &WKWebsiteDataStore, events: Arc<Events>, cookie: &WebViewCookie) -> Result<(), ModuleError> {
    cookie.validate()?;
    let fields = NSMutableDictionary::<NSString, AnyObject>::new();
    let name = NSString::from_str(&cookie.id.name);
    let domain = NSString::from_str(&cookie.id.domain);
    let path = NSString::from_str(&cookie.id.path);
    let value = NSString::from_str(&cookie.value);
    // SAFETY: All keys and values use the Foundation cookie property types.
    let native = unsafe {
        for (key, value) in
            [(NSHTTPCookieName, &name), (NSHTTPCookieDomain, &domain), (NSHTTPCookiePath, &path), (NSHTTPCookieValue, &value)]
        {
            fields.setObject_forKey(value, ProtocolObject::from_ref(key));
        }
        if cookie.secure {
            fields.setObject_forKey(ns_string!("TRUE"), ProtocolObject::from_ref(NSHTTPCookieSecure));
        }
        if cookie.http_only {
            fields.setObject_forKey(ns_string!("TRUE"), ProtocolObject::from_ref(ns_string!("HttpOnly")));
        }
        if let Some(expires) = cookie.expires {
            fields.setObject_forKey(&date(expires), ProtocolObject::from_ref(NSHTTPCookieExpires));
        }
        NSHTTPCookie::cookieWithProperties(&fields)
    }
    .filter(|native| native.isHTTPOnly() == cookie.http_only)
    .ok_or_else(|| ModuleError::InvalidArgs("WebKit rejected the cookie".into()))?;
    let done = RcBlock::new(move || events.send(WebViewEvent::CookieChanged));
    // SAFETY: The store is used on the main thread. WebKit copies the block.
    unsafe { store.httpCookieStore().setCookie_completionHandler(&native, Some(&done)) };
    Ok(())
}

pub(super) fn delete_cookie(store: &WKWebsiteDataStore, events: Arc<Events>, id: CookieId) -> Result<(), ModuleError> {
    id.validate()?;
    // SAFETY: The store is used on the main thread.
    let cookies = unsafe { store.httpCookieStore() };
    let delete_from = cookies.clone();
    let found = RcBlock::new(move |cookies: NonNull<NSArray<NSHTTPCookie>>| {
        if !events.is_active() {
            return;
        }
        // SAFETY: The cookie array is held by WebKit for the duration of the callback.
        let found = unsafe { cookies.as_ref() }.iter().find(|cookie| {
            id.name == cookie.name().to_string()
                && id.domain.eq_ignore_ascii_case(&cookie.domain().to_string())
                && id.path == cookie.path().to_string()
        });
        if let Some(cookie) = found {
            let events = events.clone();
            let done = RcBlock::new(move || events.send(WebViewEvent::CookieChanged));
            // SAFETY: The callback and store are on the same WebKit thread.
            unsafe { delete_from.deleteCookie_completionHandler(&cookie, Some(&done)) };
        } else {
            events.send(WebViewEvent::CookieChanged);
        }
    });
    // SAFETY: WebKit copies the block and calls it on the main thread.
    unsafe { cookies.getAllCookies(&found) };
    Ok(())
}

fn decode(cookie: &NSHTTPCookie) -> WebViewCookie {
    WebViewCookie {
        id: CookieId { name: cookie.name().to_string(), domain: cookie.domain().to_string(), path: cookie.path().to_string() },
        value: cookie.value().to_string(),
        secure: cookie.isSecure(),
        http_only: cookie.isHTTPOnly(),
        expires: cookie.expiresDate().and_then(|date| {
            let seconds = date.timeIntervalSince1970();
            let offset = Duration::try_from_secs_f64(seconds.abs()).ok()?;
            if seconds.is_sign_negative() { UNIX_EPOCH.checked_sub(offset) } else { UNIX_EPOCH.checked_add(offset) }
        }),
    }
}

fn date(time: SystemTime) -> Retained<NSDate> {
    let seconds = time.duration_since(UNIX_EPOCH).map_or_else(|error| -error.duration().as_secs_f64(), |offset| offset.as_secs_f64());
    NSDate::dateWithTimeIntervalSince1970(seconds)
}
