use std::ptr::null_mut;

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, Bool};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol, NSString};
use objc2_ui_kit::{UIActivityItemSource, UIActivityType, UIActivityViewController, UIView, UIViewController};
use octara::module::{ModuleError, RawNativeSurface};

use super::{Completion, Dismiss, Prepared, Result, ShareOutcome, SharePayload, array, prepare, share_failure};

struct TitleState {
    item: Retained<AnyObject>,
    title: Retained<NSString>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OctaraModuleShareTitleSource"]
    #[ivars = TitleState]
    struct TitleSource;

    unsafe impl NSObjectProtocol for TitleSource {}

    unsafe impl UIActivityItemSource for TitleSource {
        #[unsafe(method_id(activityViewControllerPlaceholderItem:))]
        fn placeholder(&self, _: &UIActivityViewController) -> Retained<AnyObject> {
            self.ivars().item.clone()
        }

        #[unsafe(method_id(activityViewController:itemForActivityType:))]
        fn item(&self, _: &UIActivityViewController, _: Option<&UIActivityType>) -> Option<Retained<AnyObject>> {
            Some(self.ivars().item.clone())
        }

        #[unsafe(method_id(activityViewController:subjectForActivityType:))]
        fn subject(&self, _: &UIActivityViewController, _: Option<&UIActivityType>) -> Retained<NSString> {
            self.ivars().title.clone()
        }
    }
);

pub(super) fn present(mtm: MainThreadMarker, raw: RawNativeSurface, payload: SharePayload, completion: Completion) -> Result<Dismiss> {
    let RawNativeSurface::UiKit { ui_view_controller, ui_view } = raw else {
        return Err(ModuleError::Unavailable);
    };
    // SAFETY: The host lends these live UIKit objects for the duration of this main-thread call.
    let presenter: &UIViewController = unsafe { ui_view_controller.cast().as_ref() };
    let view: &UIView = unsafe { ui_view.cast().as_ref() };
    if view.window().is_none() {
        return Err(ModuleError::Unavailable);
    }
    if presenter.presentedViewController().is_some() {
        return Err(ModuleError::Busy);
    }

    let Prepared { mut items, title } = prepare(payload)?;
    if let Some(title) = title
        && let Some(first) = items.first_mut()
    {
        let source = mtm.alloc::<TitleSource>().set_ivars(TitleState { item: first.clone(), title });
        // SAFETY: Initialize the allocated NSObject subclass before passing it to UIKit.
        let source: Retained<TitleSource> = unsafe { msg_send![super(source), init] };
        *first = source.into();
    }
    // SAFETY: All items are concrete system share types or a correctly typed UIActivityItemSource.
    let controller = unsafe { UIActivityViewController::initWithActivityItems_applicationActivities(mtm.alloc(), &array(&items), None) };
    if let Some(popover) = controller.popoverPresentationController() {
        popover.setSourceView(Some(view));
        popover.setSourceRect(view.bounds());
    }
    let callback = RcBlock::new(move |_: *mut UIActivityType, completed: Bool, _: *mut NSArray, error: *mut NSError| {
        // SAFETY: UIKit passes an optional live NSError for the duration of this block.
        let outcome = if let Some(error) = unsafe { error.as_ref() } {
            share_failure(error)
        } else if completed.as_bool() {
            Ok(ShareOutcome::Completed)
        } else {
            Ok(ShareOutcome::Dismissed)
        };
        completion.finish(outcome);
    });
    // SAFETY: UIKit copies the block, whose signature matches UIActivityViewControllerCompletionWithItemsHandler.
    unsafe { controller.setCompletionWithItemsHandler(RcBlock::as_ptr(&callback)) };
    presenter.presentViewController_animated_completion(&controller, true, None);
    let controller = Weak::new(&*controller);
    Ok(Box::new(move || {
        let Some(controller) = controller.load() else { return };
        // SAFETY: Passing null clears the copied completion block before dismissal.
        unsafe { controller.setCompletionWithItemsHandler(null_mut()) };
        if controller.presentingViewController().is_some() {
            controller.dismissViewControllerAnimated_completion(true, None);
        }
    }))
}
