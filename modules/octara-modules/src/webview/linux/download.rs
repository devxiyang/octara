use crate::webview::{
    DownloadDecision, DownloadId, DownloadOutcome, NavigationDecision, NavigationRequest, WebViewEvent, emit, emit_result,
};
use octara::module::{ModuleError, NativeViewEmitter};
use std::cell::Cell;
use std::collections::BTreeMap;
use url::Url;
use webkit2gtk::glib::prelude::*;
use webkit2gtk::{Download, DownloadExt, URIRequestExt, URIResponseExt, WebContext, WebContextExt, WebView, glib};

use super::{Shared, lock};

type Entries = BTreeMap<DownloadId, Entry>;

struct Entry {
    download: Download,
    status: Transfer,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Transfer {
    AwaitingResponse,
    AwaitingDestination,
    Downloading,
    Cancelled,
}

#[derive(Default)]
pub(super) struct DownloadState {
    entries: Cell<Entries>,
    next: Cell<u64>,
}

#[glib::object_subclass]
impl glib::subclass::types::ObjectSubclass for DownloadState {
    const NAME: &'static str = "OctaraWebViewDownloads";
    type Type = Downloads;
}

impl glib::subclass::object::ObjectImpl for DownloadState {}

glib::wrapper! {
    pub(super) struct Downloads(ObjectSubclass<DownloadState>);
}

impl Downloads {
    pub(super) fn connect(
        &self,
        context: &WebContext,
        view: &WebView,
        state: &Shared,
        emitter: &NativeViewEmitter,
    ) -> glib::SignalHandlerId {
        let view = view.downgrade();
        let downloads = self.downgrade();
        let state = state.clone();
        let emitter = emitter.clone();
        context.connect_download_started(move |_, download| {
            let Some(view) = view.upgrade() else { return };
            let Some(downloads) = downloads.upgrade() else { return };
            if download.web_view().as_ref() == Some(&view) {
                downloads.track(download, &state, &emitter);
            }
        })
    }

    fn track(&self, download: &Download, state: &Shared, emitter: &NativeViewEmitter) {
        use glib::subclass::types::ObjectSubclassIsExt;

        let inner = self.imp();
        let mut entries = inner.entries.take();
        let Some(next) = inner.next.get().checked_add(1).filter(|_| entries.len() < 32) else {
            inner.entries.set(entries);
            download.cancel();
            return;
        };
        inner.next.set(next);
        let id = DownloadId(next);
        entries.insert(id, Entry { download: download.clone(), status: Transfer::AwaitingResponse });
        inner.entries.set(entries);

        let weak = self.downgrade();
        let emitter_for_destination = emitter.clone();
        let state = state.clone();
        download.connect_decide_destination(move |download, filename| {
            let Some(owner) = weak.upgrade() else {
                download.cancel();
                return true;
            };
            let response = download.response();
            let url = response
                .as_ref()
                .and_then(URIResponseExt::uri)
                .or_else(|| download.request().and_then(|request| request.uri()))
                .map(|url| url.to_string())
                .unwrap_or_default();
            let request = NavigationRequest { url: url.clone(), main_frame: true, new_window: false };
            let props = lock(&state).props.clone();
            let result = props.decision(&request, false) != NavigationDecision::Cancel
                && emit_result(
                    &emitter_for_destination,
                    WebViewEvent::DownloadRequested {
                        id,
                        url,
                        suggested_filename: filename.into(),
                        mime_type: response.and_then(|response| response.mime_type()).map(|mime| mime.to_string()),
                    },
                )
                .is_ok();
            if result {
                owner.change(id, |entry| entry.status = Transfer::AwaitingDestination);
            } else {
                download.cancel();
            }
            true
        });
        let weak = self.downgrade();
        let events = emitter.clone();
        download.connect_failed(move |_, _| {
            if let Some(owner) = weak.upgrade() {
                owner.finish(id, DownloadOutcome::Failed, &events);
            }
        });
        let weak = self.downgrade();
        let events = emitter.clone();
        download.connect_finished(move |_| {
            if let Some(owner) = weak.upgrade() {
                owner.finish(id, DownloadOutcome::Completed, &events);
            }
        });
    }

    fn change<T>(&self, id: DownloadId, update: impl FnOnce(&mut Entry) -> T) -> Option<T> {
        use glib::subclass::types::ObjectSubclassIsExt;
        let mut entries = self.imp().entries.take();
        let result = entries.get_mut(&id).map(update);
        self.imp().entries.set(entries);
        result
    }

    fn finish(&self, id: DownloadId, result: DownloadOutcome, emitter: &NativeViewEmitter) {
        use glib::subclass::types::ObjectSubclassIsExt;
        let mut entries = self.imp().entries.take();
        let entry = entries.remove(&id);
        self.imp().entries.set(entries);
        let outcome = match entry.map(|entry| entry.status) {
            Some(Transfer::AwaitingDestination | Transfer::Downloading) => result,
            Some(Transfer::Cancelled) => DownloadOutcome::Cancelled,
            Some(Transfer::AwaitingResponse) | None => return,
        };
        emit(emitter, WebViewEvent::DownloadFinished { id, outcome });
    }

    pub(super) fn respond(&self, id: DownloadId, decision: DownloadDecision) -> Result<(), ModuleError> {
        decision.validate()?;
        let destination = if let DownloadDecision::Allow(path) = &decision {
            Some(Url::from_file_path(path).map_err(|()| ModuleError::InvalidArgs("invalid download path".into()))?)
        } else {
            None
        };
        let download = self
            .change(id, |entry| {
                if entry.status != Transfer::AwaitingDestination {
                    return None;
                }
                entry.status = if destination.is_some() { Transfer::Downloading } else { Transfer::Cancelled };
                Some(entry.download.clone())
            })
            .flatten()
            .ok_or_else(|| ModuleError::InvalidArgs("no pending download with that ID".into()))?;
        if let Some(destination) = destination {
            download.set_destination(destination.as_str());
        } else {
            download.cancel();
        }
        Ok(())
    }

    pub(super) fn cancel_all(&self) {
        use glib::subclass::types::ObjectSubclassIsExt;
        for (_, entry) in self.imp().entries.take() {
            entry.download.cancel();
        }
    }
}
