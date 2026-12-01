//! Queue residency for persistent Metal resources.

use super::{
    MetalRenderer, MetalWindowState,
    readers::CommandReaders,
    target::{Command, Device, Surface},
};
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::sel;
use objc2_metal::{MTLAllocation, MTLCommandQueue, MTLDevice, MTLResidencySet, MTLResidencySetDescriptor};
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub(crate) type Allocation = ProtocolObject<dyn MTLAllocation>;
pub(crate) type Queue = ProtocolObject<dyn MTLCommandQueue>;
type Set = ProtocolObject<dyn MTLResidencySet>;

pub(crate) struct Residency {
    queue: Retained<Queue>,
    set: Option<Retained<Set>>,
    tracked: HashMap<usize, Tracked>,
    revision: u64,
    next: u64,
    reap_at: Option<u64>,
    changed: bool,
    recorded: CommandReaders,
}

struct Tracked {
    allocation: Retained<Allocation>,
    revision: u64,
    retire_at: Option<u64>,
}

impl Residency {
    pub(crate) fn new(device: &Device, queue: Retained<Queue>) -> Self {
        let set =
            if device.respondsToSelector(sel!(newResidencySetWithDescriptor:error:)) && queue.respondsToSelector(sel!(addResidencySet:)) {
                let descriptor = MTLResidencySetDescriptor::new();
                device.newResidencySetWithDescriptor_error(&descriptor).ok()
            } else {
                None
            };
        if let Some(set) = &set {
            queue.addResidencySet(set);
        }
        Self {
            queue,
            set,
            tracked: HashMap::new(),
            revision: 0,
            next: 0,
            reap_at: None,
            changed: false,
            recorded: CommandReaders::default(),
        }
    }

    pub(crate) fn matches_queue(&self, queue: &Queue) -> bool {
        std::ptr::eq(&*self.queue, queue)
    }

    fn sync<'a>(&mut self, allocations: impl Iterator<Item = &'a Allocation>) {
        let Some(set) = &self.set else { return };
        self.revision = self.revision.checked_add(1).expect("Metal residency revision exhausted");
        let revision = self.revision;
        for allocation in allocations {
            let address = std::ptr::from_ref(allocation).addr();
            let tracked = self.tracked.entry(address).or_insert_with(|| {
                // The borrowed allocation is a live Metal object.
                let allocation = unsafe { Retained::retain(std::ptr::from_ref(allocation).cast_mut()) }.expect("live Metal allocation");
                set.addAllocation(&allocation);
                self.changed = true;
                Tracked { allocation, revision, retire_at: None }
            });
            tracked.revision = revision;
            tracked.retire_at = None;
        }
        // A removed allocation remains resident while any command recorded
        // against that resource snapshot is still open or executing.
        self.reap_at = self
            .tracked
            .values_mut()
            .filter(|tracked| tracked.revision != revision)
            .map(|tracked| *tracked.retire_at.get_or_insert(self.next))
            .min();
    }

    fn record(&mut self, command: Option<&Command>) {
        let Some(set) = &self.set else { return };
        let oldest = self.recorded.retire().unwrap_or(self.next);
        if self.reap_at.is_some_and(|serial| serial <= oldest) {
            self.reap_at = None;
            self.tracked.retain(|_, tracked| {
                let Some(serial) = tracked.retire_at else { return true };
                if serial > oldest {
                    self.reap_at = Some(self.reap_at.map_or(serial, |current| current.min(serial)));
                    return true;
                }
                set.removeAllocation(&tracked.allocation);
                self.changed = true;
                false
            });
        }
        if let Some(command) = command {
            self.recorded.record(self.next, command);
            self.next = self.next.checked_add(1).expect("Metal residency command serial exhausted");
        }

        if std::mem::take(&mut self.changed) {
            set.commit();
        }
    }
}

impl MetalRenderer {
    pub(super) fn update_residency(&mut self, dirty: bool, command: Option<&Command>) -> Duration {
        let resources = &mut self.resources;
        let Some(residency) = resources.residency.as_mut() else { return Duration::ZERO };
        let started = dirty.then(Instant::now);
        if dirty {
            let windows = self.windows.values().map(|(_, state)| state).chain(std::iter::once(&self.offscreen));
            residency.sync(
                resources
                    .atlases
                    .allocations()
                    .chain(resources.chunk_pool.allocations())
                    .chain(windows.flat_map(MetalWindowState::allocations)),
            );
        }
        residency.record(command);
        started.map_or(Duration::ZERO, |started| started.elapsed())
    }
}

impl MetalWindowState {
    fn allocations(&self) -> impl Iterator<Item = &Allocation> {
        self.ring
            .buffer()
            .map(|buffer| ProtocolObject::from_ref(&**buffer))
            .into_iter()
            .chain(self.surface.iter().flat_map(Surface::allocations))
            .chain(self.attachments.allocations())
            .chain(self.custom_passes.allocations())
    }

    pub(super) fn take_allocations_changed(&mut self) -> bool {
        self.surface.as_mut().is_some_and(Surface::take_allocations_changed)
            | self.attachments.take_allocations_changed()
            | self.custom_passes.take_allocations_changed()
    }
}

impl Drop for Residency {
    fn drop(&mut self) {
        if let Some(set) = &self.set {
            self.queue.removeResidencySet(set);
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use objc2_metal::{MTLCommandBuffer, MTLCreateSystemDefaultDevice, MTLResourceOptions, MTLSharedEvent};

    #[test]
    fn retires_changed_allocations_after_the_last_reader() {
        objc2::rc::autoreleasepool(|_| {
            let Some(device) = MTLCreateSystemDefaultDevice() else {
                assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a Metal device is required");
                return;
            };
            let queue = device.newCommandQueue().expect("Metal residency test queue");
            let mut residency = Residency::new(&device, queue.clone());
            if residency.set.is_none() {
                return;
            }
            let first = device.newBufferWithLength_options(256, MTLResourceOptions::StorageModePrivate).unwrap();
            let second = device.newBufferWithLength_options(256, MTLResourceOptions::StorageModePrivate).unwrap();
            let gate = device.newSharedEvent().expect("Metal residency test event");
            let unblock = std::mem::DropGuard::new((), |()| gate.setSignaledValue(1));
            let command = queue.commandBuffer().expect("Metal residency test command");
            command.encodeWaitForEvent_value(ProtocolObject::from_ref(&*gate), 1);
            residency.sync(std::iter::once(ProtocolObject::from_ref(&*first)));
            residency.record(Some(&command));
            command.commit();

            residency.sync(std::iter::once(ProtocolObject::from_ref(&*second)));
            let revision = residency.revision;
            residency.record(None);
            assert_eq!(residency.tracked.len(), 2);

            drop(unblock);
            command.waitUntilCompleted();
            residency.record(None);
            assert_eq!(residency.revision, revision);
            assert_eq!(residency.tracked.len(), 1);
            assert!(residency.tracked.contains_key(&Retained::as_ptr(&second).addr()));
        });
    }
}
