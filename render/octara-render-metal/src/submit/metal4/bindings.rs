//! Persistent argument tables and copied inline constants for a retired frame slot.

use crate::{
    MetalError,
    target::{self, Buffer, Device},
};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;
use std::{
    cell::{Cell, RefCell},
    ptr,
};

const CONSTANT_SLAB_BYTES: usize = 16 * 1024;
const CONSTANT_ALIGNMENT: usize = 16;
const BUFFER_BINDINGS: usize = 31;
const TEXTURE_BINDINGS: usize = 128;

type NativeTable = ProtocolObject<dyn MTL4ArgumentTable>;

pub(super) struct Table {
    native: Retained<NativeTable>,
    buffers: Cell<u32>,
    textures: Cell<u128>,
}

impl Table {
    pub(super) fn new(device: &Device) -> Result<Self, MetalError> {
        let descriptor = MTL4ArgumentTableDescriptor::new();
        descriptor.setMaxBufferBindCount(BUFFER_BINDINGS);
        descriptor.setMaxTextureBindCount(TEXTURE_BINDINGS);
        descriptor.setInitializeBindings(true);
        let native = device.newArgumentTableWithDescriptor_error(&descriptor).map_err(|error| error.to_string())?;
        Ok(Self { native, buffers: Cell::new(0), textures: Cell::new(0) })
    }

    pub(super) fn native(&self) -> &NativeTable {
        &self.native
    }

    pub(super) fn clear(&self) {
        let mut buffers = self.buffers.replace(0);
        while buffers != 0 {
            let slot = buffers.trailing_zeros() as usize;
            buffers &= buffers - 1;
            // The descriptor covers every recorded bound slot, and zero clears it.
            unsafe { self.native.setAddress_atIndex(0, slot) };
        }
        let mut textures = self.textures.replace(0);
        while textures != 0 {
            let slot = textures.trailing_zeros() as usize;
            textures &= textures - 1;
            // A zero resource ID clears this texture argument.
            unsafe { self.native.setTexture_atIndex(std::mem::zeroed::<MTLResourceID>(), slot) };
        }
    }

    pub(super) fn address(&self, slot: usize, address: u64) {
        assert!(slot < BUFFER_BINDINGS);
        self.buffers.set(self.buffers.get() | (1 << slot));
        // The address is from a resident Metal allocation or zero.
        unsafe { self.native.setAddress_atIndex(address, slot) };
    }

    pub(super) fn buffer(&self, slot: usize, buffer: &ProtocolObject<dyn MTLBuffer>, offset: usize) {
        self.address(slot, buffer.gpuAddress() + offset as u64);
    }

    pub(super) fn texture(&self, slot: usize, texture: &ProtocolObject<dyn MTLTexture>) {
        assert!(slot < TEXTURE_BINDINGS);
        self.textures.set(self.textures.get() | (1 << slot));
        // The argument table slot is in bounds and the frame owns residency.
        unsafe { self.native.setTexture_atIndex(texture.gpuResourceID(), slot) };
    }
}

pub(super) struct Constants {
    device: Retained<Device>,
    buffers: RefCell<Vec<Buffer>>,
    residency: Retained<ProtocolObject<dyn MTLResidencySet>>,
    offset: Cell<usize>,
}

impl Constants {
    pub(super) fn new(device: Retained<Device>) -> Result<Self, MetalError> {
        let descriptor = MTLResidencySetDescriptor::new();
        descriptor.setLabel(Some(&objc2_foundation::NSString::from_str("Octara Metal 4 inline constants")));
        let residency = device.newResidencySetWithDescriptor_error(&descriptor).map_err(|error| error.to_string())?;
        let first = target::shared_buffer(&device, CONSTANT_SLAB_BYTES)?;
        residency.addAllocation(ProtocolObject::from_ref(&*first));
        residency.commit();
        Ok(Self { device, buffers: RefCell::new(vec![first]), residency, offset: Cell::new(0) })
    }

    pub(super) fn reset(&self) {
        self.offset.set(0);
    }

    pub(super) fn residency(&self) -> &ProtocolObject<dyn MTLResidencySet> {
        &self.residency
    }

    pub(super) fn copy(&self, bytes: &[u8]) -> Result<u64, MetalError> {
        if bytes.len() > CONSTANT_SLAB_BYTES {
            return Err("Metal 4 inline constant exceeds its binding size".into());
        }
        let mut address = self.offset.get().next_multiple_of(CONSTANT_ALIGNMENT);
        if address % CONSTANT_SLAB_BYTES + bytes.len() > CONSTANT_SLAB_BYTES {
            address = address.next_multiple_of(CONSTANT_SLAB_BYTES);
        }
        let mut buffers = self.buffers.borrow_mut();
        let index = address / CONSTANT_SLAB_BYTES;
        if index == buffers.len() {
            let buffer = target::shared_buffer(&self.device, CONSTANT_SLAB_BYTES)?;
            self.residency.addAllocation(ProtocolObject::from_ref(&*buffer));
            self.residency.commit();
            buffers.push(buffer);
        }

        let buffer = &buffers[index];
        let offset = address % CONSTANT_SLAB_BYTES;
        // This retired slot is exclusively recording and the allocated range fits this slab.
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.contents().cast::<u8>().as_ptr().add(offset), bytes.len()) };
        self.offset.set(address + bytes.len());
        Ok(buffer.gpuAddress() + offset as u64)
    }
}
