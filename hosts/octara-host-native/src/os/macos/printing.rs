use crate::os::ServiceCleanup;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSPrintInfo, NSPrintOperation, NSPrintingPaginationMode, NSTextView, NSWindow};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use octara_core::model::ask::{PrintDocument, PrintOutcome, ServiceError, ServiceOutcome};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

thread_local! {
    static PRINTING: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn present(window: Retained<NSWindow>, document: PrintDocument, send: impl Fn(ServiceOutcome) + 'static) -> ServiceCleanup {
    let cancelled = Arc::new(AtomicBool::new(false));
    let active = cancelled.clone();
    // The print panel runs AppKit's modal loop. Enter it after the shell callback releases the driver.
    super::asks::later(move || {
        if active.load(Ordering::Relaxed) {
            return;
        }
        if !window.isVisible() {
            send(ServiceOutcome::Error(ServiceError::Unavailable));
            return;
        }
        if PRINTING.replace(true) {
            send(ServiceOutcome::Error(ServiceError::Busy));
            return;
        }
        let outcome = run(MainThreadMarker::from(&*window), &document);
        PRINTING.set(false);
        if !active.load(Ordering::Relaxed) {
            send(ServiceOutcome::Print(outcome));
        }
    });
    Box::new(move || cancelled.store(true, Ordering::Relaxed))
}

fn run(mtm: MainThreadMarker, document: &PrintDocument) -> PrintOutcome {
    let info = NSPrintInfo::new();
    let width = (info.paperSize().width - info.leftMargin() - info.rightMargin()).max(1.0);
    info.setHorizontalPagination(NSPrintingPaginationMode::Fit);
    info.setVerticalPagination(NSPrintingPaginationMode::Automatic);
    info.setVerticallyCentered(false);
    let text = NSTextView::initWithFrame(mtm.alloc(), NSRect::new(NSPoint::ZERO, NSSize::new(width, 20.0)));
    text.setVerticallyResizable(true);
    text.setMaxSize(NSSize::new(width, f64::MAX));
    text.setString(&NSString::from_str(&document.text));
    text.sizeToFit();
    let operation = NSPrintOperation::printOperationWithView_printInfo(&text, &info);
    operation.setJobTitle(Some(&NSString::from_str(&document.title)));
    if operation.runOperation() { PrintOutcome::Submitted } else { PrintOutcome::Dismissed }
}
