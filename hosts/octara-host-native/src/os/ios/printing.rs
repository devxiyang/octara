use crate::os::ServiceCleanup;
use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2_core_foundation::{CGRect, CGSize};
use objc2_foundation::{NSError, NSString};
use objc2_ui_kit::{UIPrintInfo, UIPrintInteractionController, UISimpleTextPrintFormatter, UIView};
use octara_core::model::ask::{PrintDocument, PrintOutcome, ServiceError, ServiceOutcome};
use std::cell::Cell;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

thread_local! {
    static PRINTING: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn present(view: &UIView, document: PrintDocument, send: impl Fn(ServiceOutcome) + 'static) -> ServiceCleanup {
    let mtm = MainThreadMarker::from(view);
    if !UIPrintInteractionController::isPrintingAvailable(mtm) || view.window().is_none() {
        send(ServiceOutcome::Error(ServiceError::Unavailable));
        return Box::new(|| {});
    }
    if PRINTING.replace(true) {
        send(ServiceOutcome::Error(ServiceError::Busy));
        return Box::new(|| {});
    }
    let controller = UIPrintInteractionController::sharedPrintController(mtm);
    let info = UIPrintInfo::printInfo(mtm);
    info.setJobName(&NSString::from_str(&document.title));
    controller.setPrintInfo(Some(&info));
    let formatter = UISimpleTextPrintFormatter::initWithText(mtm.alloc(), &NSString::from_str(&document.text));
    controller.setPrintFormatter(Some(&formatter));

    let active = Arc::new(AtomicBool::new(true));
    let pending = active.clone();
    let send = Arc::new(send);
    let reply = send.clone();
    let complete = RcBlock::new(move |_: NonNull<UIPrintInteractionController>, completed: objc2::runtime::Bool, error: *mut NSError| {
        if pending.swap(false, Ordering::Relaxed) {
            PRINTING.set(false);
            let outcome = if !error.is_null() {
                ServiceOutcome::Error(ServiceError::Failed)
            } else {
                ServiceOutcome::Print(if completed.as_bool() { PrintOutcome::Submitted } else { PrintOutcome::Dismissed })
            };
            reply(outcome);
        }
    });
    let anchor = CGRect::new(view.bounds().mid(), CGSize::new(1.0, 1.0));
    // SAFETY: UIKit copies the block and runs it on the main thread. The anchor belongs to this view.
    let shown = unsafe { controller.presentFromRect_inView_animated_completionHandler(anchor, view, true, RcBlock::as_ptr(&complete)) };
    if !shown && active.swap(false, Ordering::Relaxed) {
        PRINTING.set(false);
        send(ServiceOutcome::Error(ServiceError::Failed));
    }
    Box::new(move || {
        if active.swap(false, Ordering::Relaxed) {
            controller.dismissAnimated(false);
            PRINTING.set(false);
        }
    })
}
