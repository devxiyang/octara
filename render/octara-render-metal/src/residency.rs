use crate::{
    MetalError,
    target::{Command, Device, Queue},
};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;

pub(crate) struct Residency {
    queue: Option<Retained<Queue>>,
    set: Retained<ProtocolObject<dyn MTLResidencySet>>,
}

// Metal queue residency objects may be retained across threads. The renderer
// serializes allocation edits and commits with a context lock or the window owner.
unsafe impl Send for Residency {}

impl Residency {
    pub(crate) fn new(device: &Device, queue: Option<Retained<Queue>>, name: &str) -> Result<Self, MetalError> {
        let descriptor = MTLResidencySetDescriptor::new();
        descriptor.setLabel(Some(&objc2_foundation::NSString::from_str(name)));
        let set = device.newResidencySetWithDescriptor_error(&descriptor).map_err(|error| error.to_string())?;
        if let Some(queue) = &queue {
            queue.addResidencySet(&set);
        }
        Ok(Self { queue, set })
    }

    pub(crate) fn attach(&self, command: &Command) {
        command.useResidencySet(&self.set);
    }

    pub(crate) fn add(&mut self, allocation: &ProtocolObject<dyn MTLAllocation>) {
        self.set.addAllocation(allocation);
    }

    pub(crate) fn remove(&mut self, allocation: &ProtocolObject<dyn MTLAllocation>) {
        self.set.removeAllocation(allocation);
    }

    pub(crate) fn commit(&mut self) {
        self.set.commit();
    }

    pub(crate) fn allocated_bytes(&self) -> u64 {
        self.set.allocatedSize()
    }
}

impl Drop for Residency {
    fn drop(&mut self) {
        if let Some(queue) = &self.queue {
            queue.removeResidencySet(&self.set);
        }
    }
}
