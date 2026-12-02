//! Metal 4 queues, recording slots, and retirement.

mod bindings;
pub(crate) mod counters;
mod encoder;
mod flight;

pub(crate) use self::flight::Metal4Prepared;

use self::bindings::{Constants, Table};
use self::flight::Flight;
use crate::{MetalError, target::Device};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use std::{
    cell::{Cell, RefCell},
    sync::{Arc, Mutex},
};

type Command = ProtocolObject<dyn MTL4CommandBuffer>;
type Event = ProtocolObject<dyn MTLSharedEvent>;
type Allocation = ProtocolObject<dyn MTLAllocation>;
type Compute = ProtocolObject<dyn MTL4ComputeCommandEncoder>;
type ResidentSet = ProtocolObject<dyn MTLResidencySet>;

#[derive(Clone)]
pub(crate) struct Metal4Queue(Arc<QueueState>);

struct QueueState {
    native: Retained<ProtocolObject<dyn MTL4CommandQueue>>,
    submission: Mutex<()>,
}

// The queue has immutable identity. A lock keeps event and drawable operations
// adjacent to their associated commit, including commits by other windows.
unsafe impl Send for QueueState {}
unsafe impl Sync for QueueState {}

impl Metal4Queue {
    pub(crate) fn new(device: &Device) -> Result<Self, MetalError> {
        let native = device.newMTL4CommandQueue().ok_or("Could not create the Metal 4 queue")?;
        Ok(Self(Arc::new(QueueState { native, submission: Mutex::new(()) })))
    }

    pub(crate) fn identity(&self) -> usize {
        std::ptr::from_ref(&*self.0.native).addr()
    }

    pub(crate) fn drain(&self) -> Result<(), MetalError> {
        let event = self.0.native.device().newSharedEvent().ok_or("Could not create the Metal 4 drain timeline")?;
        {
            let _submission = self.0.submission.lock().expect("Metal 4 queue submission");
            self.0.native.signalEvent_value(ProtocolObject::from_ref(&*event), 1);
        }
        if event.waitUntilSignaledValue_timeoutMS(1, 5000) {
            Ok(())
        } else {
            Err("The Metal 4 queue did not reach its drain timeline".into())
        }
    }
}

pub(crate) struct Metal4Window {
    slots: [Arc<Slot>; 2],
    epoch: Cell<u64>,
}

impl Metal4Window {
    pub(crate) fn new(device: &Device) -> Result<Self, MetalError> {
        let event = device.newSharedEvent().ok_or("Could not create the Metal 4 retirement timeline")?;
        Ok(Self { slots: [Arc::new(Slot::new(device, &event)?), Arc::new(Slot::new(device, &event)?)], epoch: Cell::new(0) })
    }

    pub(crate) fn begin(&self, queue: &Metal4Queue) -> Result<Metal4Frame<'_>, MetalError> {
        let epoch = self.epoch.get().checked_add(1).ok_or("The Metal 4 frame epoch exhausted its timeline")?;
        let slot = &self.slots[(epoch & 1) as usize];
        if Arc::strong_count(slot) != 1 {
            return Err("The Metal 4 recording slot still has an owner".into());
        }
        slot.flight.begin(&slot.event, epoch)?;
        self.epoch.set(epoch);
        slot.allocator.reset();
        slot.constants.reset();
        slot.temporary.clear();
        slot.command.beginCommandBufferWithAllocator(&slot.allocator);
        slot.command.useResidencySet(slot.constants.residency());
        Ok(Metal4Frame {
            slot,
            queue: queue.clone(),
            epoch,
            compute: RefCell::new(None),
            error: RefCell::new(None),
            recording: Cell::new(true),
        })
    }

    pub(crate) fn is_available(&self) -> bool {
        self.epoch.get().checked_add(1).is_some_and(|epoch| {
            let slot = &self.slots[(epoch & 1) as usize];
            Arc::strong_count(slot) == 1 && slot.flight.is_available(&slot.event)
        })
    }

    pub(crate) fn allocated_bytes(&self) -> [u64; 2] {
        self.slots.each_ref().map(|slot| slot.allocator.allocatedSize())
    }
}

struct Slot {
    allocator: Retained<ProtocolObject<dyn MTL4CommandAllocator>>,
    event: Retained<Event>,
    command: Retained<Command>,
    pass: Retained<MTL4RenderPassDescriptor>,
    constants: Constants,
    temporary: TemporaryAllocations,
    compute: Table,
    vertex: Table,
    fragment: Table,
    tile: Table,
    object: Table,
    mesh: Table,
    fences: RefCell<Vec<usize>>,
    flight: Flight,
}

// The window's owning thread exclusively records the slot. Feedback keeps it
// alive while Metal works and accesses only the synchronized flight state.
unsafe impl Send for Slot {}
unsafe impl Sync for Slot {}

impl Slot {
    fn new(device: &Device, event: &Retained<Event>) -> Result<Self, MetalError> {
        let allocator = device.newCommandAllocator().ok_or("Could not create a Metal 4 command allocator")?;
        let command = device.newCommandBuffer().ok_or("Could not create a Metal 4 command buffer")?;
        Ok(Self {
            constants: Constants::new(command.device())?,
            temporary: TemporaryAllocations::new(device)?,
            pass: MTL4RenderPassDescriptor::new(),
            compute: Table::new(device)?,
            vertex: Table::new(device)?,
            fragment: Table::new(device)?,
            tile: Table::new(device)?,
            object: Table::new(device)?,
            mesh: Table::new(device)?,
            fences: RefCell::new(Vec::new()),
            allocator,
            event: event.clone(),
            command,
            flight: Flight::default(),
        })
    }
}

struct TemporaryAllocations {
    set: Retained<ResidentSet>,
    owned: RefCell<Vec<Retained<Allocation>>>,
}

impl TemporaryAllocations {
    fn new(device: &Device) -> Result<Self, MetalError> {
        let descriptor = MTLResidencySetDescriptor::new();
        descriptor.setLabel(Some(&objc2_foundation::NSString::from_str("Octara Metal 4 temporary attachments")));
        let set = device.newResidencySetWithDescriptor_error(&descriptor).map_err(|error| error.to_string())?;
        Ok(Self { set, owned: RefCell::new(Vec::new()) })
    }

    fn prepare(&self, command: &Command) {
        if !self.owned.borrow().is_empty() {
            self.set.commit();
            command.useResidencySet(&self.set);
        }
    }

    fn clear(&self) {
        let mut owned = self.owned.borrow_mut();
        if !owned.is_empty() {
            self.set.removeAllAllocations();
            self.set.commit();
            owned.clear();
        }
    }

    fn record(&self, allocation: &Allocation) {
        if !self.set.containsAllocation(allocation) {
            let allocation = retained(allocation);
            self.set.addAllocation(&allocation);
            self.owned.borrow_mut().push(allocation);
        }
    }
}

pub(crate) struct Metal4Frame<'a> {
    slot: &'a Arc<Slot>,
    queue: Metal4Queue,
    epoch: u64,
    compute: RefCell<Option<Retained<Compute>>>,
    error: RefCell<Option<MetalError>>,
    recording: Cell<bool>,
}

impl Metal4Frame<'_> {
    pub(crate) fn finish(self) -> Result<Metal4Prepared, MetalError> {
        self.end_recording();
        if let Some(error) = self.error.borrow_mut().take() {
            return Err(error);
        }
        self.slot.flight.recorded();
        Ok(Metal4Prepared::new(self.slot.clone(), self.queue.clone(), self.epoch))
    }

    pub(crate) fn retain_allocation(&self, allocation: &Allocation) {
        self.slot.temporary.record(allocation);
    }

    fn end_recording(&self) {
        if self.recording.replace(false) {
            self.end_compute();
            self.slot.temporary.prepare(&self.slot.command);
            self.slot.command.endCommandBuffer();
        }
    }

    fn end_compute(&self) {
        if let Some(encoder) = self.compute.borrow_mut().take() {
            encoder.endEncoding();
            self.slot.fences.borrow_mut().clear();
        }
    }

    fn bind_constant(&self, table: &Table, index: usize, bytes: &[u8]) {
        match self.slot.constants.copy(bytes) {
            Ok(address) => table.address(index, address),
            Err(error) => *self.error.borrow_mut() = Some(error),
        }
    }

    fn valid(&self) -> bool {
        self.error.borrow().is_none()
    }
}

impl Drop for Metal4Frame<'_> {
    fn drop(&mut self) {
        self.end_recording();
        self.slot.flight.abort_recording();
    }
}

fn retained<T: objc2::Message>(value: &T) -> Retained<T> {
    // The reference proves the object remains live through the retain call.
    unsafe { Retained::retain(std::ptr::from_ref(value).cast_mut()) }.expect("live Metal object")
}
