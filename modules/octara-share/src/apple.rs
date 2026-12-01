use std::ptr::{NonNull, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker};
use objc2_foundation::{
    NSArray, NSCocoaErrorDomain, NSData, NSError, NSItemProvider, NSItemProviderRepresentationVisibility, NSProgress, NSString, NSURL,
    NSUserCancelledError,
};
use objc2_uniform_type_identifiers::UTType;
use octara::module::{CallTicket, ModuleCallCx, ModuleDispatcher, ModuleError};

use super::{PresentShare, Result, ShareFile, ShareOutcome, SharePayload};

#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "macos")]
mod macos;

#[derive(Default)]
pub(super) struct Share {
    pending: Option<Pending>,
}

impl Share {
    pub(super) fn present(&mut self, ticket: CallTicket, payload: SharePayload, cx: &ModuleCallCx<'_>) -> Result<()> {
        if self.pending.as_ref().is_some_and(|pending| !pending.completion.is_finished()) {
            return Err(ModuleError::Busy);
        }
        self.pending = None;
        let mtm = MainThreadMarker::new().ok_or(ModuleError::Unavailable)?;
        let raw = cx.surface().and_then(|surface| surface.raw_native()).ok_or(ModuleError::Unavailable)?;
        let completion = Completion { ticket, dispatcher: cx.dispatcher(), finished: Arc::new(AtomicBool::new(false)) };
        #[cfg(target_os = "ios")]
        let dismiss = ios::present(mtm, raw, payload, completion.clone())?;
        #[cfg(target_os = "macos")]
        let dismiss = macos::present(mtm, raw, payload, completion.clone())?;
        self.pending = Some(Pending { completion, dismiss: Some(dismiss) });
        Ok(())
    }

    pub(super) fn cancel(&mut self, ticket: CallTicket) {
        if self.pending.as_ref().is_some_and(|pending| pending.completion.ticket == ticket) {
            self.pending = None;
        }
    }
}

type Dismiss = Box<dyn FnOnce()>;

struct Pending {
    completion: Completion,
    dismiss: Option<Dismiss>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.completion.finished.swap(true, Ordering::AcqRel)
            && let Some(dismiss) = self.dismiss.take()
        {
            dismiss();
        }
    }
}

#[derive(Clone)]
struct Completion {
    ticket: CallTicket,
    dispatcher: ModuleDispatcher,
    finished: Arc<AtomicBool>,
}

impl Completion {
    fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    fn finish(&self, outcome: Result<ShareOutcome>) {
        if !self.finished.swap(true, Ordering::AcqRel) {
            let _ = self.dispatcher.resolve::<PresentShare>(self.ticket, outcome);
        }
    }
}

fn share_failure(error: &NSError) -> Result<ShareOutcome> {
    // SAFETY: NSCocoaErrorDomain is a process-wide immutable NSString.
    if error.code() == NSUserCancelledError && &*error.domain() == unsafe { NSCocoaErrorDomain } {
        Ok(ShareOutcome::Dismissed)
    } else {
        Err(ModuleError::Failed("the system could not share the content".into()))
    }
}

struct Prepared {
    items: Vec<Retained<AnyObject>>,
    title: Option<Retained<NSString>>,
}

fn prepare(payload: SharePayload) -> Result<Prepared> {
    let mut items = Vec::new();
    let title = payload.title.filter(|title| !title.is_empty()).map(|title| NSString::from_str(&title));
    if let Some(text) = payload.text.filter(|text| !text.is_empty()) {
        items.push(NSString::from_str(&text).into());
    }
    if let Some(url) = payload.url {
        let url = NSURL::URLWithString(&NSString::from_str(&url))
            .ok_or_else(|| ModuleError::InvalidArgs("sharing requires a valid absolute link".into()))?;
        items.push(url.into());
    }
    items.extend(payload.files.into_iter().map(|file| file_provider(file).into()));
    if items.is_empty()
        && let Some(title) = &title
    {
        items.push(title.clone().into());
    }
    Ok(Prepared { items, title })
}

fn array(items: &[Retained<AnyObject>]) -> Retained<NSArray> {
    NSArray::from_retained_slice(items)
}

type DataCompletion = NonNull<DynBlock<dyn Fn(*mut NSData, *mut NSError)>>;

fn file_provider(file: ShareFile) -> Retained<NSItemProvider> {
    let provider = NSItemProvider::init(NSItemProvider::alloc());
    let name = NSString::from_str(&file.name);
    let kind = UTType::typeWithMIMEType(&NSString::from_str(&file.media_type))
        .or_else(|| {
            let (_, extension) = file.name.rsplit_once('.')?;
            UTType::typeWithFilenameExtension(&NSString::from_str(extension))
        })
        .map_or_else(|| NSString::from_str("public.data"), |kind| kind.identifier());
    provider.setSuggestedName(Some(&name));

    let data = NSData::from_vec(file.bytes);
    let load = RcBlock::new(move |callback: DataCompletion| -> *mut NSProgress {
        // SAFETY: NSItemProvider supplies the live completion block for each load.
        unsafe { callback.as_ref() }.call((Retained::as_ptr(&data).cast_mut(), null_mut()));
        null_mut()
    });
    // SAFETY: The block captures immutable, Send + Sync NSData and calls the supplied completion synchronously.
    unsafe {
        provider.registerDataRepresentationForTypeIdentifier_visibility_loadHandler(
            &kind,
            NSItemProviderRepresentationVisibility::All,
            &load,
        );
    }
    provider
}
