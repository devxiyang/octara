use crate::{VulkanError, context::Device};
use ash::vk;
use bytemuck::{Pod, cast_slice};
use std::{ptr::NonNull, sync::Arc};

pub(crate) struct Buffer {
    pub(crate) raw: vk::Buffer,
    pub(crate) address: u64,
    pub(crate) size: u64,
    memory: vk::DeviceMemory,
    mapped: Option<NonNull<u8>>,
    allocation_size: u64,
    coherent: bool,
    device: Arc<Device>,
}

enum Placement {
    Device,
    FrameStaging,
    MappedFrame,
}

impl Buffer {
    pub(crate) fn new(device: &Arc<Device>, size: u64, usage: vk::BufferUsageFlags) -> Result<Self, VulkanError> {
        Self::allocate(device, &buffer_info(size, usage), Placement::Device)
    }

    pub(crate) fn frame_staging(device: &Arc<Device>, size: u64, usage: vk::BufferUsageFlags) -> Result<Self, VulkanError> {
        Self::allocate(device, &buffer_info(size, usage), Placement::FrameStaging)
    }

    pub(crate) fn mapped_frame(device: &Arc<Device>, size: u64) -> Result<Self, VulkanError> {
        Self::allocate(device, &buffer_info(size, vk::BufferUsageFlags::STORAGE_BUFFER), Placement::MappedFrame)
    }

    fn allocate(device: &Arc<Device>, create: &vk::BufferCreateInfo<'_>, placement: Placement) -> Result<Self, VulkanError> {
        // SAFETY: The device is live. The buffer is owned by the guard from creation onward.
        let raw = unsafe { device.raw.create_buffer(create, None) }?;
        let mut result = Self {
            raw,
            address: 0,
            size: create.size,
            memory: vk::DeviceMemory::null(),
            mapped: None,
            allocation_size: 0,
            coherent: false,
            device: device.clone(),
        };
        // SAFETY: The buffer was created on this device.
        let requirements = unsafe { device.raw.get_buffer_memory_requirements(raw) };
        let compatible = requirements.memory_type_bits;
        let device_local = vk::MemoryPropertyFlags::DEVICE_LOCAL;
        let visible = vk::MemoryPropertyFlags::HOST_VISIBLE;
        let coherent = vk::MemoryPropertyFlags::HOST_COHERENT;
        let (memory_type, mapped) = match placement {
            Placement::Device => (device.memory_type(compatible, device_local)?, false),
            Placement::FrameStaging => {
                (device.find_memory_type(compatible, visible | coherent).map_or_else(|| device.memory_type(compatible, visible), Ok)?, true)
            }
            Placement::MappedFrame => (
                device.find_memory_type(compatible, MAPPED_FRAME_MEMORY).ok_or_else(|| {
                    octara_render::capabilities::UnsupportedGpuHardware::new("the Vulkan frame buffer has no coherent device-local memory")
                        .0
                })?,
                true,
            ),
        };
        let mut flags = vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
        let allocate =
            vk::MemoryAllocateInfo::default().allocation_size(requirements.size).memory_type_index(memory_type).push_next(&mut flags);
        // SAFETY: The memory type is compatible with the buffer and declared usage.
        result.memory = unsafe { device.raw.allocate_memory(&allocate, None) }?;
        unsafe { device.raw.bind_buffer_memory(raw, result.memory, 0) }?;
        result.allocation_size = requirements.size;
        result.coherent = device.memory_flags(memory_type).contains(coherent);
        if mapped {
            // SAFETY: Memory is host-visible and has not already been mapped.
            let pointer = unsafe { device.raw.map_memory(result.memory, 0, requirements.size, vk::MemoryMapFlags::empty()) }?;
            result.mapped = NonNull::new(pointer.cast());
            if result.mapped.is_none() {
                return Err(VulkanError::Invalid("Vulkan returned a null mapped address"));
            }
        }
        // SAFETY: The buffer has device-address usage and bound device-address memory.
        result.address = unsafe { device.raw.get_buffer_device_address(&vk::BufferDeviceAddressInfo::default().buffer(raw)) };
        Ok(result)
    }

    pub(crate) fn belongs_to(&self, device: &Arc<Device>) -> bool {
        Arc::ptr_eq(&self.device, device)
    }

    fn mapped_range(&self, offset: usize, size: usize) -> Option<vk::MappedMemoryRange<'static>> {
        assert!(offset <= self.size as usize && size <= self.size as usize - offset);
        if !self.coherent && size != 0 {
            let atom = self.device.limits.non_coherent_atom_size;
            let offset = offset as u64;
            let start = offset / atom * atom;
            let end = (offset + size as u64).next_multiple_of(atom).min(self.allocation_size);
            return Some(vk::MappedMemoryRange::default().memory(self.memory).offset(start).size(end - start));
        }
        None
    }

    pub(crate) fn flush(&self, offset: usize, size: usize) -> Result<(), VulkanError> {
        if let Some(range) = self.mapped_range(offset, size) {
            // SAFETY: The complete allocation is mapped, and both endpoints satisfy the atom-size requirements.
            unsafe { self.device.raw.flush_mapped_memory_ranges(&[range]) }?;
        }
        Ok(())
    }

    /// GPU writes to the range must have completed before making them visible on the CPU.
    pub(crate) fn invalidate(&self, offset: usize, size: usize) -> Result<(), VulkanError> {
        if let Some(range) = self.mapped_range(offset, size) {
            // SAFETY: The complete allocation is mapped and the range is atom-aligned.
            unsafe { self.device.raw.invalidate_mapped_memory_ranges(&[range]) }?;
        }
        Ok(())
    }

    pub(crate) fn write<T: Pod>(&mut self, values: &[T]) {
        self.write_at(0, values);
    }

    pub(crate) fn write_at<T: Pod>(&mut self, offset: usize, values: &[T]) {
        let source = cast_slice::<T, u8>(values);
        assert!(offset <= self.size as usize && source.len() <= self.size as usize - offset);
        let pointer = self.mapped.expect("mapped Vulkan buffer");
        // SAFETY: The destination is mapped, in bounds, and exclusively leased to the CPU.
        unsafe { std::ptr::copy_nonoverlapping(source.as_ptr(), pointer.as_ptr().add(offset), source.len()) };
    }

    /// The caller must have observed completion of all GPU writes to this slot.
    pub(crate) unsafe fn read<T: Pod>(&self, len: usize) -> &[T] {
        assert!(len <= self.size as usize / size_of::<T>());
        let mapped = self.mapped.expect("mapped Vulkan buffer").cast::<T>();
        assert!(mapped.as_ptr().is_aligned());
        // SAFETY: Bounds and alignment are checked and the GPU has handed ownership to the CPU.
        unsafe { std::slice::from_raw_parts(mapped.as_ptr(), len) }
    }
}

pub(crate) const MAPPED_FRAME_MEMORY: vk::MemoryPropertyFlags = vk::MemoryPropertyFlags::from_raw(
    vk::MemoryPropertyFlags::DEVICE_LOCAL.as_raw()
        | vk::MemoryPropertyFlags::HOST_VISIBLE.as_raw()
        | vk::MemoryPropertyFlags::HOST_COHERENT.as_raw(),
);

fn buffer_info(size: u64, usage: vk::BufferUsageFlags) -> vk::BufferCreateInfo<'static> {
    vk::BufferCreateInfo::default().size(size.max(16)).usage(usage | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS)
}

impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: The owner fences GPU use before dropping resources. Null handles are accepted.
        unsafe {
            if self.mapped.is_some() {
                self.device.raw.unmap_memory(self.memory);
            }
            self.device.raw.destroy_buffer(self.raw, None);
            self.device.raw.free_memory(self.memory, None);
        }
    }
}

pub(crate) struct Image {
    pub(crate) raw: vk::Image,
    pub(crate) view: vk::ImageView,
    pub(crate) memory: vk::DeviceMemory,
    pub(crate) device: Arc<Device>,
}

impl Image {
    pub(crate) fn new(
        device: &Arc<Device>,
        extent: vk::Extent2D,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        aspect: vk::ImageAspectFlags,
    ) -> Result<Self, VulkanError> {
        Self::with_levels(device, extent, format, usage, aspect, 1)
    }

    pub(crate) fn unbound(device: &Arc<Device>, raw: vk::Image) -> Self {
        Self { raw, view: vk::ImageView::null(), memory: vk::DeviceMemory::null(), device: device.clone() }
    }

    pub(crate) fn with_levels(
        device: &Arc<Device>,
        extent: vk::Extent2D,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        aspect: vk::ImageAspectFlags,
        levels: u32,
    ) -> Result<Self, VulkanError> {
        let create = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D { width: extent.width, height: extent.height, depth: 1 })
            .mip_levels(levels)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(usage);
        // SAFETY: The device is live. The guard handles errors during subsequent initialization.
        let raw = unsafe { device.raw.create_image(&create, None) }?;
        let mut result = Self::unbound(device, raw);
        // SAFETY: The image belongs to this device and its requirements stay valid until destruction.
        let requirements = unsafe { device.raw.get_image_memory_requirements(raw) };
        let memory_type = device.memory_type(requirements.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)?;
        let mut info = vk::MemoryDedicatedAllocateInfo::default().image(raw);
        let allocate =
            vk::MemoryAllocateInfo::default().allocation_size(requirements.size).memory_type_index(memory_type).push_next(&mut info);
        // SAFETY: The allocation type is permitted for this image and satisfies its requirements.
        result.memory = unsafe { device.raw.allocate_memory(&allocate, None) }?;
        unsafe { device.raw.bind_image_memory(raw, result.memory, 0) }?;
        result.view = image_view_levels(device, raw, format, aspect, levels)?;
        Ok(result)
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        // SAFETY: The owner fences GPU use before dropping resources. Null handles are accepted.
        unsafe {
            self.device.raw.destroy_image_view(self.view, None);
            self.device.raw.destroy_image(self.raw, None);
            self.device.raw.free_memory(self.memory, None);
        }
    }
}

pub(crate) fn image_view(
    device: &Device,
    image: vk::Image,
    format: vk::Format,
    aspect: vk::ImageAspectFlags,
) -> Result<vk::ImageView, VulkanError> {
    image_view_levels(device, image, format, aspect, 1)
}

pub(crate) fn image_view_levels(
    device: &Device,
    image: vk::Image,
    format: vk::Format,
    aspect: vk::ImageAspectFlags,
    levels: u32,
) -> Result<vk::ImageView, VulkanError> {
    let create = vk::ImageViewCreateInfo::default()
        .image(image)
        .view_type(vk::ImageViewType::TYPE_2D)
        .format(format)
        .subresource_range(range(aspect).level_count(levels));
    // SAFETY: The supplied image belongs to the device and has the declared format/aspect.
    Ok(unsafe { device.raw.create_image_view(&create, None) }?)
}

pub(crate) fn range(aspect: vk::ImageAspectFlags) -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange::default().aspect_mask(aspect).level_count(1).layer_count(1)
}

pub(crate) fn layers(aspect: vk::ImageAspectFlags) -> vk::ImageSubresourceLayers {
    vk::ImageSubresourceLayers::default().aspect_mask(aspect).layer_count(1)
}

pub(crate) fn image_barrier(
    image: vk::Image,
    aspect: vk::ImageAspectFlags,
    source: (vk::ImageLayout, vk::PipelineStageFlags2, vk::AccessFlags2),
    target: (vk::ImageLayout, vk::PipelineStageFlags2, vk::AccessFlags2),
) -> vk::ImageMemoryBarrier2<'static> {
    vk::ImageMemoryBarrier2::default()
        .image(image)
        .subresource_range(range(aspect))
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .old_layout(source.0)
        .src_stage_mask(source.1)
        .src_access_mask(source.2)
        .new_layout(target.0)
        .dst_stage_mask(target.1)
        .dst_access_mask(target.2)
}
