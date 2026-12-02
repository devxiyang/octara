use crate::{MetalError, target::Device};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;

pub(crate) struct Residency {
    set: Retained<ProtocolObject<dyn MTLResidencySet>>,
}

pub(crate) struct SharedResidency(Retained<ProtocolObject<dyn MTLResidencySet>>);

// The context serializes allocation edits. Multiple queues may use a committed set.
unsafe impl Send for SharedResidency {}
unsafe impl Sync for SharedResidency {}

impl SharedResidency {
    pub(crate) fn new(set: &ProtocolObject<dyn MTLResidencySet>) -> Self {
        // SAFETY: The borrowed object remains live through the retain.
        Self(unsafe { Retained::retain(std::ptr::from_ref(set).cast_mut()) }.expect("live Metal residency set"))
    }

    pub(crate) fn set(&self) -> &ProtocolObject<dyn MTLResidencySet> {
        &self.0
    }
}

// Metal queue residency objects may be retained across threads. The renderer
// serializes allocation edits and commits with a context lock or the window owner.
unsafe impl Send for Residency {}

impl Residency {
    pub(crate) fn new(device: &Device, name: &str) -> Result<Self, MetalError> {
        let descriptor = MTLResidencySetDescriptor::new();
        descriptor.setLabel(Some(&objc2_foundation::NSString::from_str(name)));
        let set = device.newResidencySetWithDescriptor_error(&descriptor).map_err(|error| error.to_string())?;
        Ok(Self { set })
    }

    pub(crate) fn set(&self) -> &ProtocolObject<dyn MTLResidencySet> {
        &self.set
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
