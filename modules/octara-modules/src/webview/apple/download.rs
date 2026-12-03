use super::delegate::WebDelegate;
use super::request_url;
use crate::webview::{DownloadDecision, DownloadId, DownloadOutcome, NavigationDecision, NavigationRequest, WebViewEvent, emit_result};
use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, Message};
use objc2_foundation::{NSData, NSError, NSHTTPURLResponse, NSString, NSURL, NSURLRequest, NSURLResponse};
use objc2_web_kit::{WKDownload, WKDownloadRedirectPolicy};
use octara::module::ModuleError;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::ptr::{NonNull, null_mut};

const MAX_DOWNLOADS: usize = 32;

struct Download {
    native: Retained<WKDownload>,
    destination: Option<RcBlock<dyn Fn(*mut NSURL)>>,
}

#[derive(Default)]
pub(super) struct Downloads {
    next: Cell<u64>,
    entries: Cell<BTreeMap<DownloadId, Download>>,
}

impl WebDelegate {
    pub(super) fn begin_download(&self, download: &WKDownload) {
        // SAFETY: Called from WebKit's main-thread navigation delegate.
        unsafe { download.setDelegate(Some(ProtocolObject::from_ref(self))) };
    }

    pub(super) fn respond_to_download(&self, id: DownloadId, decision: DownloadDecision) -> Result<(), ModuleError> {
        decision.validate()?;
        let downloads = &self.ivars().downloads;
        let mut entries = downloads.entries.take();
        let done = entries.get_mut(&id).and_then(|entry| entry.destination.take());
        let cancel = decision == DownloadDecision::Cancel;
        if done.is_some() && cancel {
            entries.remove(&id);
        }
        downloads.entries.set(entries);
        let done = done.ok_or_else(|| ModuleError::InvalidArgs("no pending download with that ID".into()))?;
        let destination = if let DownloadDecision::Allow(path) = decision {
            let path = CString::new(path.as_os_str().as_bytes()).expect("validated download path");
            let raw = NonNull::new(path.as_ptr().cast_mut()).expect("C string has an address");
            // SAFETY: Foundation copies the valid NUL-terminated path.
            Some(unsafe { NSURL::fileURLWithFileSystemRepresentation_isDirectory_relativeToURL(raw, false, None) })
        } else {
            None
        };
        // Completing the WebKit block may reenter the delegate.
        done.call((destination.as_ref().map_or(null_mut(), |destination| Retained::as_ptr(destination).cast_mut()),));
        if cancel {
            self.events().send(WebViewEvent::DownloadFinished { id, outcome: DownloadOutcome::Cancelled });
        }
        Ok(())
    }

    pub(super) fn cancel_downloads(&self) {
        for (_, entry) in self.ivars().downloads.entries.take() {
            // SAFETY: WebKit delegates and downloads are used on the main thread.
            unsafe { entry.native.setDelegate(None) };
            if let Some(done) = entry.destination {
                done.call((null_mut(),));
            } else {
                // SAFETY: This download received a destination and is still active.
                unsafe { entry.native.cancel(None) };
            }
        }
    }

    fn settle_download(&self, native: &WKDownload, outcome: DownloadOutcome) {
        let downloads = &self.ivars().downloads;
        let mut entries = downloads.entries.take();
        let id = entries.iter().find(|(_, entry)| std::ptr::eq(&*entry.native, native)).map(|(id, _)| *id);
        if let Some(id) = id {
            entries.remove(&id);
        }
        downloads.entries.set(entries);
        if let Some(id) = id {
            self.events().send(WebViewEvent::DownloadFinished { id, outcome });
        }
    }
}

pub(super) fn accept_destination(
    delegate: &WebDelegate,
    download: &WKDownload,
    response: &NSURLResponse,
    filename: &NSString,
    done: &DynBlock<dyn Fn(*mut NSURL)>,
) {
    let events = delegate.events();
    let downloads = &delegate.ivars().downloads;
    let mut entries = downloads.entries.take();
    let url = response.URL().and_then(|url| url.absoluteString()).map(|url| url.to_string()).unwrap_or_default();
    let request = NavigationRequest { url, main_frame: true, new_window: false };
    let next = downloads.next.get().checked_add(1);
    if !events.is_active() || entries.len() >= MAX_DOWNLOADS || !events.permits(&request.url) || next.is_none() {
        downloads.entries.set(entries);
        done.call((null_mut(),));
        return;
    }
    let next = next.expect("checked download sequence");
    downloads.next.set(next);
    let id = DownloadId(next);
    let event = WebViewEvent::DownloadRequested {
        id,
        url: request.url,
        suggested_filename: filename.to_string(),
        mime_type: response.MIMEType().map(|value| value.to_string()),
    };
    if emit_result(&events.emitter, event).is_err() {
        downloads.entries.set(entries);
        done.call((null_mut(),));
        return;
    }
    entries.insert(id, Download { native: download.retain(), destination: Some(done.copy()) });
    downloads.entries.set(entries);
}

pub(super) fn redirect(
    delegate: &WebDelegate,
    _download: &WKDownload,
    _response: &NSHTTPURLResponse,
    request: &NSURLRequest,
    done: &DynBlock<dyn Fn(WKDownloadRedirectPolicy)>,
) {
    let request = NavigationRequest { url: request_url(request).unwrap_or_default(), main_frame: true, new_window: false };
    let allowed = delegate.events().is_active() && delegate.events().decision(&request) != NavigationDecision::Cancel;
    done.call((if allowed { WKDownloadRedirectPolicy::Allow } else { WKDownloadRedirectPolicy::Cancel },));
}

pub(super) fn finished(delegate: &WebDelegate, download: &WKDownload) {
    delegate.settle_download(download, DownloadOutcome::Completed);
}

pub(super) fn failed(delegate: &WebDelegate, download: &WKDownload, _error: &NSError, _resume: Option<&NSData>) {
    delegate.settle_download(download, DownloadOutcome::Failed);
}
