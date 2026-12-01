//! Persistent mapped Vulkan upload slices, paced by a single timeline semaphore.

use crate::{device::Device, ring_timestamps::Timestamps};
use ash::vk;
use std::{ptr::NonNull, sync::Arc};

pub const FRAME_SLICES: usize = 4;
const IN_FLIGHT: u64 = 2;
const INITIAL_SLICE: usize = 4 * 1024 * 1024;

const _: () = assert!(FRAME_SLICES.is_power_of_two() && INITIAL_SLICE.is_power_of_two());

pub struct FrameRing {
    timeline: Arc<Timeline>,
    arena: Arena,
    slots: Vec<Slot>,
    slice_capacity: usize,
    next: usize,
    last: u64,
    timestamps: Option<Timestamps>,
}

impl FrameRing {
    pub fn new(device: Arc<Device>) -> Result<Self, String> {
        let timeline = Arc::new(Timeline::new(device.clone())?);
        let arena = Arena::new(device.clone(), INITIAL_SLICE * FRAME_SLICES)?;
        let slots = (0..FRAME_SLICES).map(|_| Slot::new(device.clone())).collect::<Result<_, _>>()?;
        let timestamps = Timestamps::new(device)?;
        Ok(Self { timeline, arena, slots, slice_capacity: INITIAL_SLICE, next: 0, last: 0, timestamps })
    }

    /// Grows the arena to a power of two after draining its previous users.
    pub fn ensure_capacity(&mut self, bytes: usize) -> Result<(), String> {
        if bytes <= self.slice_capacity {
            return Ok(());
        }
        let size = bytes.checked_next_power_of_two().ok_or("The Vulkan frame slice is too large")?;
        let capacity = size.checked_mul(FRAME_SLICES).ok_or("The Vulkan upload ring is too large")?;
        let replacement = Arena::new(self.timeline.device.clone(), capacity)?;
        self.wait(self.last)?;
        self.arena = replacement;
        self.slice_capacity = size;
        for slot in &mut self.slots {
            slot.held.clear();
        }
        Ok(())
    }

    pub fn begin(&mut self) -> Result<Frame<'_>, String> {
        let index = self.next;
        let wait = self.last.saturating_sub(IN_FLIGHT - 1).max(self.slots[index].submission);
        self.wait(wait)?;
        let slot = &mut self.slots[index];
        slot.held.clear();
        let device = &self.timeline.device;
        let raw = device.raw();
        // SAFETY: The corresponding timeline completion precedes every reset of this pool.
        device.check("reset command pool", unsafe { raw.reset_command_pool(slot.pool, vk::CommandPoolResetFlags::empty()) })?;
        let info = vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        // SAFETY: The slot owns a reset primary command buffer for this frame exclusively.
        device.check("begin command recording", unsafe { raw.begin_command_buffer(slot.command, &info) })?;
        if let Some(timestamps) = &self.timestamps {
            timestamps.start(slot.command, index);
        }
        let cursor = index * self.slice_capacity;
        let end = cursor + self.slice_capacity;
        Ok(Frame { ring: self, index, cursor, end, submitted: false })
    }

    pub fn completed(&self) -> Result<u64, String> {
        self.timeline.completed()
    }

    /// Release frame-held objects after the device consumes each submission.
    pub fn collect_completed(&mut self) -> Result<u64, String> {
        let completed = self.completed()?;
        for slot in &mut self.slots {
            if slot.submission <= completed {
                slot.held.clear();
            }
        }
        Ok(completed)
    }

    pub(crate) fn gpu_time(&self, submission: u64) -> Option<std::time::Duration> {
        let slot = self.slots.iter().position(|slot| slot.submission == submission)?;
        self.timestamps.as_ref()?.span(slot)
    }

    pub fn wait(&self, value: u64) -> Result<(), String> {
        if value > self.last {
            return Err("The Vulkan frame has not been submitted".into());
        }
        self.timeline.wait(value)
    }

    #[cfg(test)]
    /// The caller must initialize the specified bytes on the GPU and publish those writes to the host.
    pub(crate) unsafe fn read_completed(&self, slice: BufferSlice, bytes: usize) -> &[u8] {
        assert_eq!(slice.buffer, self.arena.buffer);
        assert_eq!(self.last, self.completed().unwrap());
        let start = usize::try_from(slice.offset).unwrap();
        assert!(bytes as u64 <= slice.size && start.checked_add(bytes).unwrap() <= self.slice_capacity * FRAME_SLICES);
        // SAFETY: The caller initialized the bytes. The arena still owns the completed range.
        unsafe { std::slice::from_raw_parts(self.arena.mapped.unwrap().as_ptr().add(start), bytes) }
    }
}

impl Drop for FrameRing {
    fn drop(&mut self) {
        if self.wait(self.last).is_err() {
            let _ = self.timeline.device.idle();
        }
    }
}

/// One pending command buffer and its exclusively writable mapped slice.
pub struct Frame<'a> {
    ring: &'a mut FrameRing,
    index: usize,
    cursor: usize,
    end: usize,
    submitted: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct BufferSlice {
    pub buffer: vk::Buffer,
    pub offset: vk::DeviceSize,
    pub address: vk::DeviceAddress,
    pub size: vk::DeviceSize,
}

impl Frame<'_> {
    pub fn command(&self) -> vk::CommandBuffer {
        self.ring.slots[self.index].command
    }

    pub fn slot(&self) -> usize {
        self.index
    }

    pub fn buffer(&self) -> vk::Buffer {
        self.ring.arena.buffer
    }

    /// Keeps an owned resource alive until the queue consumes this frame's commands.
    pub fn retain<T: Send + 'static>(&mut self, value: T) {
        self.ring.slots[self.index].held.push(Box::new(value));
    }

    pub fn write(&mut self, bytes: &[u8], alignment: usize) -> Result<BufferSlice, String> {
        let slice = self.reserve(bytes.len(), alignment)?;
        // SAFETY: The slice is within the mapped buffer and exclusive to this recording.
        unsafe { self.ring.arena.write_at(slice.offset as usize, bytes) };
        Ok(slice)
    }

    pub(crate) fn reserve(&mut self, bytes: usize, alignment: usize) -> Result<BufferSlice, String> {
        if !alignment.is_power_of_two() {
            return Err("Vulkan buffer alignment must be a power of two".into());
        }
        let start = self.cursor.checked_next_multiple_of(alignment).ok_or("Vulkan buffer offset overflow")?;
        let end = start.checked_add(bytes).filter(|&end| end <= self.end).ok_or("The Vulkan frame slice is full")?;
        let arena = &self.ring.arena;
        self.cursor = end;
        Ok(arena.slice(start, bytes))
    }

    /// Submit the current recording and signal its timeline position.
    ///
    /// # Safety
    ///
    /// Commands and extra semaphore operations must be valid for this device/queue.
    /// Referenced resources must stay live until the returned submission completes.
    pub unsafe fn submit(
        mut self,
        waits: &[vk::SemaphoreSubmitInfo<'_>],
        signals: &[vk::SemaphoreSubmitInfo<'_>],
    ) -> Result<Submission, String> {
        let command = self.command();
        let timeline = &self.ring.timeline;
        let device = &timeline.device;
        let raw = device.raw();
        let value = self.ring.last.checked_add(1).ok_or("Vulkan timeline values exhausted")?;
        if let Some(timestamps) = &self.ring.timestamps {
            timestamps.end(command, self.index);
        }
        // SAFETY: This recording owns the command buffer, and the caller recorded valid commands.
        device.check("end command recording", unsafe { raw.end_command_buffer(command) })?;
        let commands = [vk::CommandBufferSubmitInfo::default().command_buffer(command)];
        let completion =
            vk::SemaphoreSubmitInfo::default().semaphore(timeline.raw).value(value).stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS);
        let mut stack = [vk::SemaphoreSubmitInfo::default(); 8];
        let mut overflow = Vec::new();
        let signals: &[_] = if signals.len() < stack.len() {
            stack[..signals.len()].copy_from_slice(signals);
            stack[signals.len()] = completion;
            &stack[..=signals.len()]
        } else {
            overflow.reserve(signals.len() + 1);
            overflow.extend_from_slice(signals);
            overflow.push(completion);
            &overflow
        };
        let info = vk::SubmitInfo2::default().command_buffer_infos(&commands).wait_semaphore_infos(waits).signal_semaphore_infos(signals);
        // SAFETY: The shared queue is serialized, and all handles are live through submission.
        device.check("submit frame", device.with_queue(|queue| unsafe { raw.queue_submit2(queue, &[info], vk::Fence::null()) }))?;
        self.ring.slots[self.index].submission = value;
        self.ring.last = value;
        self.ring.next = (self.index + 1) & (FRAME_SLICES - 1);
        self.submitted = true;
        Ok(Submission { timeline: timeline.clone(), value })
    }
}

impl Drop for Frame<'_> {
    fn drop(&mut self) {
        if !self.submitted {
            self.ring.slots[self.index].held.clear();
        }
    }
}

/// A timeline position that can outlive the ring's current recording.
#[derive(Clone)]
pub struct Submission {
    timeline: Arc<Timeline>,
    value: u64,
}

impl Submission {
    pub fn value(&self) -> u64 {
        self.value
    }

    pub fn wait(&self) -> Result<(), String> {
        self.timeline.wait(self.value)
    }
}

struct Timeline {
    device: Arc<Device>,
    raw: vk::Semaphore,
}

impl Timeline {
    fn new(device: Arc<Device>) -> Result<Self, String> {
        let mut typ = vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
        let info = vk::SemaphoreCreateInfo::default().push_next(&mut typ);
        // SAFETY: Device creation enabled timeline semaphores.
        let raw = device.check("create frame timeline", unsafe { device.raw().create_semaphore(&info, None) })?;
        Ok(Self { device, raw })
    }

    fn wait(&self, value: u64) -> Result<(), String> {
        if value == 0 {
            return Ok(());
        }
        let semaphores = [self.raw];
        let values = [value];
        let info = vk::SemaphoreWaitInfo::default().semaphores(&semaphores).values(&values);
        // SAFETY: The timeline is owned through the wait, and the value has been submitted.
        self.device.check("wait for frame timeline", unsafe { self.device.raw().wait_semaphores(&info, u64::MAX) })
    }

    fn completed(&self) -> Result<u64, String> {
        // SAFETY: The semaphore is a live timeline on this device.
        self.device.check("query frame timeline", unsafe { self.device.raw().get_semaphore_counter_value(self.raw) })
    }
}

impl Drop for Timeline {
    fn drop(&mut self) {
        // SAFETY: Dropping the ring drains all pending work before giving up the timeline.
        unsafe { self.device.raw().destroy_semaphore(self.raw, None) };
    }
}

struct Slot {
    device: Arc<Device>,
    pool: vk::CommandPool,
    command: vk::CommandBuffer,
    submission: u64,
    held: Vec<Box<dyn Send>>,
}

impl Slot {
    fn new(device: Arc<Device>) -> Result<Self, String> {
        let info =
            vk::CommandPoolCreateInfo::default().queue_family_index(device.queue_family()).flags(vk::CommandPoolCreateFlags::TRANSIENT);
        // SAFETY: The selected queue family was enabled during device creation.
        let pool = device.check("create frame command pool", unsafe { device.raw().create_command_pool(&info, None) })?;
        let mut slot = Self { device, pool, command: vk::CommandBuffer::null(), submission: 0, held: Vec::new() };
        let info =
            vk::CommandBufferAllocateInfo::default().command_pool(pool).level(vk::CommandBufferLevel::PRIMARY).command_buffer_count(1);
        // SAFETY: The new pool is live, empty and accessed exclusively.
        slot.command = slot.device.check("allocate frame command buffer", unsafe { slot.device.raw().allocate_command_buffers(&info) })?[0];
        Ok(slot)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        // SAFETY: On ring destruction, the last submission has completed.
        unsafe { self.device.raw().destroy_command_pool(self.pool, None) };
    }
}

pub(crate) struct Arena {
    device: Arc<Device>,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    mapped: Option<NonNull<u8>>,
    address: vk::DeviceAddress,
}

// SAFETY: Access to the mapping is restricted to unsafe writes into externally
// reserved ranges. The ring and chunk pool both reserve disjoint ranges and
// prevent further writes while any submitted commands can still read them.
unsafe impl Send for Arena {}
unsafe impl Sync for Arena {}

impl Arena {
    pub(crate) fn new(device: Arc<Device>, capacity: usize) -> Result<Self, String> {
        let usage = vk::BufferUsageFlags::TRANSFER_SRC
            | vk::BufferUsageFlags::TRANSFER_DST
            | vk::BufferUsageFlags::INDIRECT_BUFFER
            | vk::BufferUsageFlags::STORAGE_BUFFER
            | vk::BufferUsageFlags::UNIFORM_BUFFER
            | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS;
        let info = vk::BufferCreateInfo::default().size(capacity as u64).usage(usage).sharing_mode(vk::SharingMode::EXCLUSIVE);
        // SAFETY: The device supports all core buffer usages and has BDA enabled.
        let buffer = device.check("create persistent frame buffer", unsafe { device.raw().create_buffer(&info, None) })?;
        let mut arena = Self { device, buffer, memory: vk::DeviceMemory::null(), mapped: None, address: 0 };
        let device = &arena.device;
        let raw = device.raw();
        // SAFETY: The new buffer belongs to this logical device.
        let requirements = unsafe { raw.get_buffer_memory_requirements(buffer) };
        let required = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let local = device.memory_type(
            requirements.memory_type_bits,
            required | vk::MemoryPropertyFlags::DEVICE_LOCAL,
            vk::MemoryPropertyFlags::empty(),
        );
        let nonlocal = device.memory_properties().memory_types.iter().enumerate().fold(0u32, |mask, (index, memory)| {
            if memory.property_flags.contains(vk::MemoryPropertyFlags::DEVICE_LOCAL) { mask } else { mask | (1 << index) }
        });
        let visible = device.memory_type(requirements.memory_type_bits & nonlocal, required, vk::MemoryPropertyFlags::empty());
        let alloc = |memory_type| {
            let mut flags = vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
            let info =
                vk::MemoryAllocateInfo::default().allocation_size(requirements.size).memory_type_index(memory_type).push_next(&mut flags);
            // SAFETY: The type matches the buffer requirements and allows coherent host mapping.
            unsafe { raw.allocate_memory(&info, None) }
        };
        let memory_type = local.or(visible).ok_or("No coherent host-visible Vulkan memory for the upload ring")?;
        let result = match (alloc(memory_type), visible) {
            (Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY), Some(visible)) if visible != memory_type => alloc(visible),
            (result, _) => result,
        };
        arena.memory = device.check("allocate frame memory", result)?;
        // SAFETY: Memory is dedicated to this buffer, belongs to this device and matches its requirements.
        device.check("bind frame memory", unsafe { raw.bind_buffer_memory(buffer, arena.memory, 0) })?;
        // SAFETY: The entire allocation is host-visible and is mapped exactly once.
        let mapped =
            device.check("map frame memory", unsafe { raw.map_memory(arena.memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()) })?;
        arena.mapped = Some(NonNull::new(mapped.cast()).expect("successful Vulkan map yields a pointer"));
        // SAFETY: The bound buffer and allocation were created with device-address flags.
        arena.address = unsafe { raw.get_buffer_device_address(&vk::BufferDeviceAddressInfo::default().buffer(buffer)) };
        Ok(arena)
    }

    pub(crate) fn slice(&self, start: usize, bytes: usize) -> BufferSlice {
        BufferSlice { buffer: self.buffer, offset: start as u64, address: self.address + start as u64, size: bytes as u64 }
    }

    /// The caller must own the mapped range exclusively and it must be in bounds.
    pub(crate) unsafe fn write_at(&self, start: usize, bytes: &[u8]) {
        // SAFETY: The caller reserved this range in the coherent mapping.
        unsafe { self.mapped.expect("mapped Vulkan arena").as_ptr().add(start).copy_from_nonoverlapping(bytes.as_ptr(), bytes.len()) };
    }
}

impl Drop for Arena {
    fn drop(&mut self) {
        let raw = self.device.raw();
        // SAFETY: The ring drains its users, and chunk pages remain owned by each pending read.
        unsafe {
            if self.mapped.is_some() {
                raw.unmap_memory(self.memory);
            }
            raw.destroy_buffer(self.buffer, None);
            raw.free_memory(self.memory, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::Instance;

    #[test]
    fn live_ring_wraps_four_slices_and_accepts_growth() {
        let device = match Instance::new().and_then(|instance| Device::new(instance, None)) {
            Ok(device) => device,
            Err(error) if std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => {
                eprintln!("Vulkan test skipped: {error}");
                return;
            }
            Err(error) => panic!("{error}"),
        };
        let mut ring = FrameRing::new(device.clone()).unwrap();
        let mut buffer = vk::Buffer::null();
        let mut filled_offset = 0;
        for index in 0..12 {
            let mut frame = ring.begin().unwrap();
            assert_eq!(frame.slot(), index & (FRAME_SLICES - 1));
            let slice = frame.write(&[3; 128], 256).unwrap();
            if index == 0 {
                buffer = slice.buffer;
            }
            if index == 11 {
                filled_offset = slice.offset;
                let barrier = [vk::MemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::TRANSFER)
                    .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags2::HOST)
                    .dst_access_mask(vk::AccessFlags2::HOST_READ)];
                // SAFETY: The slot reserves this aligned live range and the arena has TRANSFER_DST usage.
                unsafe {
                    device.raw().cmd_fill_buffer(frame.command(), buffer, filled_offset, slice.size, 0x09090909);
                    device.raw().cmd_pipeline_barrier2(frame.command(), &vk::DependencyInfo::default().memory_barriers(&barrier));
                }
            }
            assert_eq!(slice.buffer, buffer);
            assert_eq!(slice.offset % 256, 0);
            assert!(slice.address != 0);
            // SAFETY: Commands access this frame's reserved arena and there are no external semaphores.
            let submitted = unsafe { frame.submit(&[], &[]) }.unwrap();
            assert_eq!(submitted.value(), index as u64 + 1);
        }
        ring.wait(12).unwrap();
        assert_eq!(ring.completed().unwrap(), 12);
        // SAFETY: The timeline confirms the fill completed, and the host barrier makes it visible.
        let filled = unsafe { std::slice::from_raw_parts(ring.arena.mapped.unwrap().as_ptr().add(filled_offset as usize), 128) };
        assert_eq!(filled, &[9; 128]);
        ring.ensure_capacity(INITIAL_SLICE + 1).unwrap();
        let mut frame = ring.begin().unwrap();
        assert_ne!(frame.write(&[4; 8], 8).unwrap().buffer, buffer);
    }
}
