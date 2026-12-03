use crate::os::{PlatformEvent, PlatformSender};
use block2::RcBlock;
use dispatch2::{
    _dispatch_source_type_memorypressure, DispatchObject, DispatchQueue, DispatchRetained, DispatchSource,
    dispatch_source_memorypressure_flags_t as Flags,
};
use octara_core::model::{memory::MemoryPressure, system::SystemEvent};
use std::ptr::NonNull;

const NORMAL: usize = Flags::DISPATCH_MEMORYPRESSURE_NORMAL.0 as usize;
const WARN: usize = Flags::DISPATCH_MEMORYPRESSURE_WARN.0 as usize;
const CRITICAL: usize = Flags::DISPATCH_MEMORYPRESSURE_CRITICAL.0 as usize;

pub(super) struct Observer(DispatchRetained<DispatchSource>);

impl Observer {
    pub(super) fn new(sender: PlatformSender) -> Self {
        // SAFETY: The memory-pressure source takes a zero handle and a mask of supported flags.
        let source = unsafe {
            DispatchSource::new(
                (&raw const _dispatch_source_type_memorypressure).cast_mut(),
                0,
                NORMAL | WARN | CRITICAL,
                Some(DispatchQueue::main()),
            )
        };
        let live_source = NonNull::from(&*source);
        let callback = RcBlock::new(move || {
            // SAFETY: Dispatch invokes this handler only while its source lives. The
            // observer and callback both run on the main queue and never retain each other.
            let data = unsafe { live_source.as_ref() }.data();
            let pressure = if data & CRITICAL != 0 {
                MemoryPressure::Critical
            } else if data & WARN != 0 {
                MemoryPressure::Warning
            } else if data & NORMAL != 0 {
                MemoryPressure::Normal
            } else {
                return;
            };
            sender.send_event(PlatformEvent::System(SystemEvent::MemoryPressure(pressure)));
        });
        // SAFETY: Dispatch copies the no-argument block into the suspended source.
        unsafe { source.set_event_handler_with_block(RcBlock::as_ptr(&callback)) };
        source.activate();
        Self(source)
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        self.0.cancel();
    }
}
