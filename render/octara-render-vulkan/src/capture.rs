//! Offscreen RGBA8 readback with an explicit transfer-to-host dependency.

use crate::{Device, texture::Texture, vk};
use octara_model::{capture::PaintReceipt, paint::FrameScene};
use octara_render::plan::FrameProfile;
use std::{ptr::NonNull, sync::Arc};

pub struct Capture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub effects: Vec<PaintReceipt>,
    pub profile: FrameProfile,
}

pub(crate) fn extent(list: &FrameScene, scale: f32, maximum: u32) -> Result<[u32; 2], String> {
    let logical = [list.size.width, list.size.height];
    if logical.iter().any(|&size| !size.is_finite() || size < 0.0) {
        return Err("Vulkan capture dimensions must be finite and nonnegative".into());
    }
    let physical = logical.map(|size| (size * scale).ceil().max(1.0));
    if physical.iter().any(|&size| size > maximum as f32) {
        return Err(format!("Vulkan capture exceeds the texture dimension limit of {maximum}"));
    }
    Ok(physical.map(|size| size as u32))
}

pub(crate) struct Readback {
    device: Arc<Device>,
    buffer: vk::Buffer,
    allocation: vk::DeviceMemory,
    pointer: Option<NonNull<u8>>,
    extent: [u32; 2],
    bytes: usize,
}

impl Readback {
    pub(crate) fn new(device: &Arc<Device>, extent: [u32; 2]) -> Result<Self, String> {
        let bytes = (extent[0] as usize)
            .checked_mul(extent[1] as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .filter(|&bytes| bytes <= isize::MAX as usize)
            .ok_or("Vulkan capture byte count exceeds the host address space")?;
        let info = vk::BufferCreateInfo::default().size(bytes as u64).usage(vk::BufferUsageFlags::TRANSFER_DST);
        let raw = device.raw();
        // SAFETY: Buffer size is positive and the usage is supported by a graphics queue.
        let buffer = device.check("create capture buffer", unsafe { raw.create_buffer(&info, None) })?;
        let mut readback = Self { device: device.clone(), buffer, allocation: vk::DeviceMemory::null(), pointer: None, extent, bytes };
        // SAFETY: The buffer is live and belongs to this device.
        let required = unsafe { raw.get_buffer_memory_requirements(buffer) };
        let flags = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let kind = device
            .memory_type(required.memory_type_bits, flags, vk::MemoryPropertyFlags::HOST_CACHED)
            .ok_or("Vulkan capture requires coherent host-visible memory")?;
        let allocate = vk::MemoryAllocateInfo::default().allocation_size(required.size).memory_type_index(kind);
        // SAFETY: The selected type and allocation size satisfy the buffer's requirements.
        readback.allocation = device.check("allocate capture memory", unsafe { raw.allocate_memory(&allocate, None) })?;
        // SAFETY: Offset zero aligns the requirements and this memory is private to this buffer.
        device.check("bind capture memory", unsafe { raw.bind_buffer_memory(readback.buffer, readback.allocation, 0) })?;
        // SAFETY: The mapped range lies inside the host-visible allocation.
        let ptr = device
            .check("map capture memory", unsafe { raw.map_memory(readback.allocation, 0, bytes as u64, vk::MemoryMapFlags::empty()) })?;
        readback.pointer = NonNull::new(ptr.cast());
        Ok(readback)
    }

    pub(crate) fn record(&self, command: vk::CommandBuffer, image: &Texture) {
        let region = vk::BufferImageCopy2::default()
            .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1))
            .image_extent(vk::Extent3D { width: self.extent[0], height: self.extent[1], depth: 1 });
        let zones = [region];
        let copy = vk::CopyImageToBufferInfo2::default()
            .src_image(image.image())
            .src_image_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .dst_buffer(self.buffer)
            .regions(&zones);
        let memory = [vk::BufferMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COPY)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::HOST)
            .dst_access_mask(vk::AccessFlags2::HOST_READ)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .buffer(self.buffer)
            .size(self.bytes as u64)];
        let dependency = vk::DependencyInfo::default().buffer_memory_barriers(&memory);
        // SAFETY: The encoder left the full RGBA8 image in transfer-source layout.
        // Recording takes place outside rendering, and the buffer covers every copied texel.
        unsafe {
            self.device.raw().cmd_copy_image_to_buffer2(command, &copy);
            self.device.raw().cmd_pipeline_barrier2(command, &dependency);
        }
    }

    pub(crate) fn finish(self, effects: Vec<PaintReceipt>, profile: FrameProfile) -> Result<Capture, String> {
        let ptr = self.pointer.ok_or("Vulkan capture mapping is unavailable")?;
        // SAFETY: The caller waited for the transfer completion. The mapped, coherent
        // allocation stays live for the copy and covers exactly the initialized RGBA bytes.
        let rgba = unsafe { std::slice::from_raw_parts(ptr.as_ptr(), self.bytes) }.to_vec();
        Ok(Capture { width: self.extent[0], height: self.extent[1], rgba, effects, profile })
    }
}

impl Drop for Readback {
    fn drop(&mut self) {
        let raw = self.device.raw();
        // SAFETY: The allocation and buffer belong exclusively to this owner. In-flight
        // work has completed before normal destruction.
        unsafe {
            if self.pointer.is_some() {
                raw.unmap_memory(self.allocation);
            }
            raw.destroy_buffer(self.buffer, None);
            if self.allocation != vk::DeviceMemory::null() {
                raw.free_memory(self.allocation, None);
            }
        }
    }
}
