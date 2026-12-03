use std::cell::Cell;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::{NSSharingService, NSSharingServiceDelegate, NSSharingServicePicker, NSSharingServicePickerDelegate, NSView};
use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol, NSRectEdge, NSString};
use octara::module::{ModuleError, RawNativeSurface};

use super::{Completion, Dismiss, Prepared, Result, ShareOutcome, SharePayload, array, prepare, share_failure};

struct PickerState {
    completion: Completion,
    title: Cell<Option<Retained<NSString>>>,
    picker: Cell<Option<Retained<NSSharingServicePicker>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OctaraModuleSharePickerDelegate"]
    #[ivars = PickerState]
    struct PickerDelegate;

    unsafe impl NSObjectProtocol for PickerDelegate {}

    unsafe impl NSSharingServicePickerDelegate for PickerDelegate {
        #[unsafe(method(sharingServicePicker:didChooseSharingService:))]
        fn chose_service(&self, _: &NSSharingServicePicker, service: Option<&NSSharingService>) {
            if service.is_none() {
                self.finish(Ok(ShareOutcome::Dismissed));
            }
        }

        #[unsafe(method_id(sharingServicePicker:delegateForSharingService:))]
        fn service_delegate(
            &self,
            _: &NSSharingServicePicker,
            service: &NSSharingService,
        ) -> Option<Retained<ProtocolObject<dyn NSSharingServiceDelegate>>> {
            if let Some(title) = self.ivars().title.take() {
                service.setSubject(Some(&title));
            }
            Some(ProtocolObject::from_retained(self.retain()))
        }
    }

    unsafe impl NSSharingServiceDelegate for PickerDelegate {
        #[unsafe(method(sharingService:didShareItems:))]
        fn shared(&self, _: &NSSharingService, _: &NSArray) {
            self.finish(Ok(ShareOutcome::Completed));
        }

        #[unsafe(method(sharingService:didFailToShareItems:error:))]
        fn failed(&self, _: &NSSharingService, _: &NSArray, error: &NSError) {
            self.finish(share_failure(error));
        }
    }
);

impl PickerDelegate {
    fn finish(&self, outcome: Result<ShareOutcome>) {
        // Retain through the callback, then release the picker and its items.
        let _picker = self.ivars().picker.take();
        drop(self.ivars().title.take());
        self.ivars().completion.finish(outcome);
    }
}

pub(super) fn present(mtm: MainThreadMarker, raw: RawNativeSurface, payload: SharePayload, completion: Completion) -> Result<Dismiss> {
    let RawNativeSurface::AppKit { ns_view, .. } = raw else {
        return Err(ModuleError::Unavailable);
    };
    // SAFETY: The host lends the live main-thread NSView for the duration of the call.
    let view: &NSView = unsafe { ns_view.cast().as_ref() };
    if view.window().is_none() {
        return Err(ModuleError::Unavailable);
    }
    let Prepared { items, title } = prepare(payload)?;
    // SAFETY: These items are NSString, NSURL, or NSItemProvider, all supported by the picker.
    let picker = unsafe { NSSharingServicePicker::initWithItems(NSSharingServicePicker::alloc(), &array(&items)) };
    let delegate = mtm.alloc::<PickerDelegate>().set_ivars(PickerState {
        completion,
        title: Cell::new(title),
        picker: Cell::new(Some(picker.clone())),
    });
    // SAFETY: Initialize the allocated NSObject subclass before handing it to AppKit.
    let delegate: Retained<PickerDelegate> = unsafe { msg_send![super(delegate), init] };
    picker.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    picker.showRelativeToRect_ofView_preferredEdge(view.bounds(), view, NSRectEdge::MinY);
    Ok(Box::new(move || {
        // Keep the weakly held delegate alive for the entire presentation.
        if let Some(picker) = delegate.ivars().picker.take() {
            picker.setDelegate(None);
            picker.close();
        }
    }))
}
