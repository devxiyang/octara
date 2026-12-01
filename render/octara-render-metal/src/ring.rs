//! Shared upload storage reused after the command buffers that read it complete.

use super::{
    readers::CommandReaders,
    target::{Command, Device},
};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::{MTLBuffer, MTLDevice, MTLResourceOptions};
use octara_render::plan::{CompositorSlot, CompositorWrite};
use std::ptr;

const FRAMES: usize = 4;
pub(crate) const ALIGNMENT: usize = 256;
const INITIAL_SLICE: usize = 4 * 1024 * 1024;
const _: () = assert!(FRAMES.is_power_of_two() && INITIAL_SLICE.is_power_of_two() && INITIAL_SLICE >= 16 * 1024);

pub(crate) type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;

#[derive(Default)]
pub(crate) struct FrameRing {
    buffer: Option<Buffer>,
    slice: usize,
    next: usize,
    readers: [CommandReaders; FRAMES],
}

impl FrameRing {
    pub(crate) fn buffer(&self) -> Option<&Buffer> {
        self.buffer.as_ref()
    }

    pub(crate) fn ensure_capacity(&mut self, device: &Device, needed: usize) -> Result<bool, String> {
        if needed <= self.slice {
            return Ok(false);
        }
        let slice = needed.max(INITIAL_SLICE).checked_next_power_of_two().ok_or("Metal frame arena extent overflow")?;
        let capacity = slice.checked_mul(FRAMES).ok_or("Metal frame arena capacity overflow")?;
        let buffer = vm_buffer(device, capacity)
            .or_else(|| device.newBufferWithLength_options(capacity, MTLResourceOptions::StorageModeShared))
            .ok_or_else(|| format!("Could not allocate Octara's {capacity}-byte Metal frame arena"))?;
        // Every shader binding can initially point at a shared zeroed sentinel.
        unsafe { ptr::write_bytes(buffer.contents().cast::<u8>().as_ptr(), 0, ALIGNMENT) };
        // The residency set and the recorded commands retain the old buffer
        // until its readers finish. Waiting here could block an earlier enqueued
        // command that the caller still needs to commit.
        self.buffer = Some(buffer);
        self.slice = slice;
        self.next = 0;
        for readers in &mut self.readers {
            readers.clear();
        }
        Ok(true)
    }

    pub(crate) fn idle(&mut self, slot: usize) -> bool {
        self.readers[slot].retire().is_none()
    }

    pub(crate) fn next_slot(&mut self, exclude: Option<usize>) -> Result<usize, String> {
        let next = self.next;
        let slot = (0..FRAMES)
            .map(|offset| (next + offset) & (FRAMES - 1))
            .filter(|slot| Some(*slot) != exclude)
            .find(|&slot| self.idle(slot))
            .ok_or("Metal frame upload slices are still in use; submit, discard or finish earlier frames before retrying")?;
        self.next = (slot + 1) & (FRAMES - 1);
        Ok(slot)
    }

    pub(crate) fn writer(&mut self, slot: usize) -> Writer<'_> {
        let start = self.slice * slot;
        // The caller reserved an idle slice or is writing to a fresh arena.
        unsafe { Writer::new(self.buffer.as_ref().expect("allocated Metal frame arena"), start + ALIGNMENT..start + self.slice) }
    }

    pub(crate) fn patch_spatial(&mut self, slot: usize, offset: usize, writes: &[CompositorWrite]) {
        debug_assert!(self.idle(slot));
        let buffer = self.buffer.as_ref().expect("allocated Metal frame arena");
        // The retained table is aligned and each patch identifies an existing row.
        let rows = unsafe { buffer.contents().cast::<u8>().as_ptr().add(offset).cast::<CompositorSlot>() };
        for write in writes {
            unsafe { rows.add(write.row).write(write.slot) };
        }
    }

    pub(crate) fn record_read(&mut self, command: &Command, geometry: usize, spatial: usize) {
        for slot in std::iter::once(geometry).chain((spatial != geometry).then_some(spatial)) {
            self.idle(slot);
            self.readers[slot].record(0, command);
        }
    }
}

fn vm_buffer(device: &Device, capacity: usize) -> Option<Buffer> {
    #[cfg(target_arch = "aarch64")]
    if device.hasUnifiedMemory() {
        use octara_kernel::VmArena;
        let arena = VmArena::reserve(capacity)?;
        if capacity == arena.capacity() && arena.commit(capacity) {
            let address = arena.as_ptr();
            // Metal copies the deallocator block and invokes it when the buffer
            // has no remaining owners. Capture the mapping for that lifetime.
            let owner = std::sync::Mutex::new(Some(arena));
            let release = block2::RcBlock::new(move |_, _| {
                let mapping = owner.lock().expect("Metal VM mapping owner").take();
                drop(mapping);
            });
            // SAFETY: The mapping is page-aligned, committed, and owned by the
            // block. Only preflighted idle slices are written by the CPU.
            return unsafe {
                device.newBufferWithBytesNoCopy_length_options_deallocator(
                    address.cast(),
                    capacity,
                    MTLResourceOptions::StorageModeShared,
                    Some(&release),
                )
            };
        }
    }
    let _ = (device, capacity);
    None
}

pub(crate) struct Writer<'a> {
    buffer: &'a Buffer,
    cursor: usize,
    end: usize,
}

impl<'a> Writer<'a> {
    /// # Safety
    /// The range must be inside the shared buffer and have exclusive access
    /// for the life of this writer, including on the GPU.
    pub(crate) unsafe fn new(buffer: &'a Buffer, range: std::ops::Range<usize>) -> Self {
        debug_assert!(range.start.is_multiple_of(ALIGNMENT) && range.end <= buffer.length());
        Self { buffer, cursor: range.start, end: range.end }
    }

    pub(crate) fn write(&mut self, bytes: &[u8]) -> usize {
        if bytes.is_empty() {
            return 0;
        }
        let offset = self.cursor.next_multiple_of(ALIGNMENT);
        self.cursor = offset + bytes.len();
        assert!(self.cursor <= self.end, "Metal upload exceeded its reserved slice");
        // The slice has no GPU readers and the reservation covers the initialized bytes.
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), self.buffer.contents().cast::<u8>().as_ptr().add(offset), bytes.len()) };
        offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_metal::{MTLCommandBuffer, MTLCommandQueue, MTLCreateSystemDefaultDevice};

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn unified_device_wraps_committed_vm_pages() {
        objc2::rc::autoreleasepool(|_| {
            let Some(device) = MTLCreateSystemDefaultDevice() else {
                assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a Metal device is required");
                return;
            };
            if device.hasUnifiedMemory() {
                let buffer = vm_buffer(&device, INITIAL_SLICE).expect("UMA page-aligned Metal buffer");
                assert_eq!(buffer.length(), INITIAL_SLICE);
                assert!(buffer.contents().as_ptr().addr().is_multiple_of(octara_kernel::FRAME_PAGE_SIZE));
            }
        });
    }

    #[test]
    fn four_power_of_two_slices_preserve_two_readers() {
        objc2::rc::autoreleasepool(|_| {
            let Some(device) = MTLCreateSystemDefaultDevice() else {
                assert!(std::env::var_os("OCTARA_REQUIRE_GPU").is_none(), "a Metal device is required");
                return;
            };
            let queue = device.newCommandQueue().expect("Metal upload test queue");
            let first = queue.commandBuffer().expect("Metal upload test command");
            let second = queue.commandBuffer().expect("Metal upload test command");
            let mut ring = FrameRing::default();
            assert!(ring.ensure_capacity(&device, INITIAL_SLICE).unwrap());
            assert_eq!(ring.buffer().unwrap().length(), 16 * 1024 * 1024);

            let first_geometry = ring.next_slot(None).unwrap();
            let first_spatial = ring.next_slot(Some(first_geometry)).unwrap();
            ring.record_read(&first, first_geometry, first_spatial);
            let second_geometry = ring.next_slot(None).unwrap();
            let second_spatial = ring.next_slot(Some(second_geometry)).unwrap();
            ring.record_read(&second, second_geometry, second_spatial);
            assert_eq!([first_geometry, first_spatial, second_geometry, second_spatial], [0, 1, 2, 3]);
            assert!(ring.next_slot(None).is_err());

            first.commit();
            first.waitUntilCompleted();
            assert_eq!(ring.next_slot(None).unwrap(), 0);
            assert!(!ring.idle(second_geometry));
            assert!(!ring.idle(second_spatial));
        });
    }
}
