//! Metal command-buffer completion and loss handling.

use super::{Command, DeviceGeneration, DeviceNotice};
use block2::RcBlock;
use objc2_metal::{MTLCommandBuffer, MTLCommandBufferError, MTLCommandBufferErrorDomain, MTLCommandBufferStatus};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::NonNull;
use std::sync::Mutex;

pub(super) fn on_completed(command: &Command, complete: impl FnOnce(&Command) + Send + 'static) {
    let complete = Mutex::new(Some(complete));
    let callback = RcBlock::new(move |command: NonNull<Command>| {
        let complete = complete.lock().expect("Metal completion callback").take();
        if let Some(complete) = complete {
            // SAFETY: Metal keeps the command buffer alive through the callback.
            let command = unsafe { command.as_ref() };
            let _ = catch_unwind(AssertUnwindSafe(|| complete(command)));
        }
    });
    // SAFETY: Metal copies the block. Its captured completion state is thread-safe.
    unsafe { command.addCompletedHandler(RcBlock::as_ptr(&callback)) };
}

pub(super) struct CompletionError {
    pub(super) message: String,
    pub(super) device_lost: bool,
    not_permitted: bool,
}

pub(super) fn completion_error(command: &Command) -> Option<CompletionError> {
    if command.status() == MTLCommandBufferStatus::Completed {
        return None;
    }
    let error = command.error();
    let code = error
        .as_ref()
        .filter(|error| {
            // SAFETY: Metal owns this error-domain constant for the lifetime of the process.
            &*error.domain() == unsafe { MTLCommandBufferErrorDomain }
        })
        .map(|error| MTLCommandBufferError(error.code() as usize));
    Some(CompletionError {
        message: error.map_or_else(|| "Metal command buffer did not complete".into(), |error| error.to_string()),
        device_lost: matches!(code, Some(MTLCommandBufferError::AccessRevoked | MTLCommandBufferError::DeviceRemoved)),
        not_permitted: code == Some(MTLCommandBufferError::NotPermitted),
    })
}

pub(super) fn report_draw_failure(generation: &DeviceGeneration, command: &Command) {
    if let Some(error) = completion_error(command) {
        if error.device_lost {
            generation.mark_metal_lost();
        } else if !error.not_permitted && !generation.is_stopped() {
            generation.notify(DeviceNotice::Failed(error.message));
        }
    }
}
