//! Weak command references with reusable Objective-C runtime storage.

use super::target::Command;
use objc2::{ffi, rc::Retained, runtime::AnyObject};
use objc2_metal::{MTLCommandBuffer, MTLCommandBufferStatus};
use std::{cell::UnsafeCell, ptr};

#[derive(Default)]
pub(crate) struct CommandReaders {
    slots: Vec<Reader>,
}

struct Reader {
    serial: Option<u64>,
    command: WeakCommand,
}

impl CommandReaders {
    pub(crate) fn record(&mut self, serial: u64, command: &Command) {
        if let Some(reader) = self.slots.iter_mut().find(|reader| reader.serial.is_none()) {
            reader.command.set(Some(command));
            reader.serial = Some(serial);
        } else {
            self.slots.push(Reader { serial: Some(serial), command: WeakCommand::new(command) });
        }
    }

    /// Discard completed, failed, and released commands. Return the oldest pending serial.
    pub(crate) fn retire(&mut self) -> Option<u64> {
        self.slots
            .iter_mut()
            .filter_map(|reader| {
                let serial = reader.serial?;
                if reader.command.pending() {
                    Some(serial)
                } else {
                    reader.clear();
                    None
                }
            })
            .min()
    }

    pub(crate) fn clear(&mut self) {
        for reader in &mut self.slots {
            reader.clear();
        }
    }
}

impl Reader {
    fn clear(&mut self) {
        if self.serial.take().is_some() {
            self.command.set(None);
        }
    }
}

/// The runtime registers the boxed address, which stays stable as the pool grows.
/// All access to the weak slot goes through the Objective-C runtime.
struct WeakCommand(Box<UnsafeCell<*mut AnyObject>>);

impl WeakCommand {
    fn new(command: &Command) -> Self {
        let storage = Box::new(UnsafeCell::new(ptr::null_mut()));
        // SAFETY: The address is stable and unregistered. The borrowed command is live.
        unsafe { ffi::objc_initWeak(storage.get(), command_ptr(command)) };
        Self(storage)
    }

    fn set(&mut self, command: Option<&Command>) {
        let value = command.map_or(ptr::null_mut(), command_ptr);
        // SAFETY: The address was initialized once and the new value is live or null.
        unsafe { ffi::objc_storeWeak(self.0.get(), value) };
    }

    fn pending(&self) -> bool {
        // SAFETY: The runtime returns null or a +1 reference to the registered command.
        let raw = unsafe { ffi::objc_loadWeakRetained(self.0.get()) }.cast::<Command>();
        // SAFETY: Only live Metal command buffers are stored in this slot.
        let command = unsafe { Retained::from_raw(raw) };
        command.is_some_and(|command| !matches!(command.status(), MTLCommandBufferStatus::Completed | MTLCommandBufferStatus::Error))
    }
}

impl Drop for WeakCommand {
    fn drop(&mut self) {
        // SAFETY: The slot is still registered at its original address.
        unsafe { ffi::objc_destroyWeak(self.0.get()) };
    }
}

fn command_ptr(command: &Command) -> *mut AnyObject {
    ptr::from_ref(command).cast_mut().cast()
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use objc2::{rc::autoreleasepool, runtime::ProtocolObject};
    use objc2_metal::{MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLSharedEvent};

    #[test]
    fn reuses_released_slots_without_retiring_pending_commands() {
        autoreleasepool(|_| {
            let Some(device) = MTLCreateSystemDefaultDevice() else {
                assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a Metal device is required");
                return;
            };
            let queue = device.newCommandQueue().expect("Metal reader test queue");
            let gate = device.newSharedEvent().expect("Metal reader test event");
            let unblock = std::mem::DropGuard::new((), |()| gate.setSignaledValue(1));
            let mut readers = CommandReaders::default();
            let abandoned = autoreleasepool(|_| queue.commandBuffer().expect("uncommitted Metal command"));
            let pending = queue.commandBuffer().expect("pending Metal command");
            pending.encodeWaitForEvent_value(ProtocolObject::from_ref(&*gate), 1);
            readers.record(11, &abandoned);
            readers.record(12, &pending);
            pending.commit();
            assert_eq!(readers.retire(), Some(11));
            let first_address = readers.slots[0].command.0.get();

            drop(abandoned);
            assert_eq!(readers.retire(), Some(12));
            let next = autoreleasepool(|_| queue.commandBuffer().expect("next uncommitted Metal command"));
            readers.record(13, &next);
            assert_eq!(readers.slots.len(), 2);
            assert_eq!(readers.slots[0].command.0.get(), first_address);
            assert_eq!(readers.retire(), Some(12));

            drop(unblock);
            pending.waitUntilCompleted();
            assert_eq!(readers.retire(), Some(13));
            drop(next);
            assert_eq!(readers.retire(), None);
        });
    }
}
