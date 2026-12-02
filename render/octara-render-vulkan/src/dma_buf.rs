use crate::{
    GpuContext, VulkanError,
    context::Commands,
    memory::{self, Image},
};
use ash::{khr, vk};
use octara_model::image::{ExternalTextureHandle, ExternalTextureKind};
use std::{
    os::fd::{AsRawFd, IntoRawFd, OwnedFd},
    sync::Arc,
};

/// Byte order of a packed, premultiplied sRGB DMA-BUF image.
#[derive(Clone, Copy)]
pub enum DmaBufOrder {
    Rgba8,
    Bgra8,
}

/// One already synchronized RGB media frame supplied by a native producer.
pub struct DmaBufFrame {
    pub fd: OwnedFd,
    pub size: [u32; 2],
    pub order: DmaBufOrder,
    pub drm_modifier: u64,
    pub offset: u64,
    pub row_pitch: u64,
}

/// Binds the producer's memory directly to a bindless Vulkan image.
///
/// # Safety
///
/// The caller must supply a genuine DMA-BUF with the declared format, extent, plane layout and
/// modifier. Producer writes have to retire before import. The producer may reuse the backing
/// only after scene references to the imported frame have been removed and all draws using it have retired.
pub unsafe fn import_dma_buf(context: &Arc<GpuContext>, frame: DmaBufFrame) -> Result<ExternalTextureHandle, VulkanError> {
    let device = &context.device;
    if !device.dma_buf {
        return Err(VulkanError::Invalid("this Vulkan device does not support DMA-BUF memory imports"));
    }
    if frame.size.contains(&0)
        || frame.size.into_iter().any(|size| size > device.limits.max_image_dimension2_d)
        || frame.row_pitch < u64::from(frame.size[0]) * 4
    {
        return Err(VulkanError::Invalid("the DMA-BUF frame dimensions or row pitch are invalid"));
    }
    if !device.drm_modifiers && frame.drm_modifier != 0 {
        return Err(VulkanError::Invalid("this Vulkan device cannot import the requested DRM modifier"));
    }

    let format = match frame.order {
        DmaBufOrder::Rgba8 => vk::Format::R8G8B8A8_SRGB,
        DmaBufOrder::Bgra8 => vk::Format::B8G8R8A8_SRGB,
    };
    let usage = vk::ImageUsageFlags::SAMPLED;
    let handle_type = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
    let tiling = if device.drm_modifiers { vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT } else { vk::ImageTiling::LINEAR };
    let mut external_properties = vk::ExternalImageFormatProperties::default();
    let mut output = vk::ImageFormatProperties2::default().push_next(&mut external_properties);
    let mut external_format = vk::PhysicalDeviceExternalImageFormatInfo::default().handle_type(handle_type);
    let mut modifier_info = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
        .drm_format_modifier(frame.drm_modifier)
        .sharing_mode(vk::SharingMode::EXCLUSIVE);
    let query = vk::PhysicalDeviceImageFormatInfo2::default()
        .format(format)
        .ty(vk::ImageType::TYPE_2D)
        .usage(usage)
        .tiling(tiling)
        .push_next(&mut external_format);
    let query = if device.drm_modifiers { query.push_next(&mut modifier_info) } else { query };
    // SAFETY: Query structures match the selected device and live for the operation.
    unsafe { device.probe.instance().get_physical_device_image_format_properties2(device.adapter.physical_device, &query, &mut output) }?;
    if !external_properties.external_memory_properties.external_memory_features.contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE) {
        return Err(VulkanError::Invalid("the Vulkan device cannot sample this DMA-BUF image format"));
    }

    let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(handle_type);
    let layouts = [vk::SubresourceLayout::default().offset(frame.offset).row_pitch(frame.row_pitch)];
    let mut modifier =
        vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default().drm_format_modifier(frame.drm_modifier).plane_layouts(&layouts);
    let extent = vk::Extent3D { width: frame.size[0], height: frame.size[1], depth: 1 };
    let info = vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .format(format)
        .extent(extent)
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .tiling(tiling)
        .usage(usage)
        .push_next(&mut external);
    let info = if device.drm_modifiers { info.push_next(&mut modifier) } else { info };
    // SAFETY: The caller owns the producer metadata and the prior query permits this image.
    let raw = unsafe { device.raw.create_image(&info, None) }?;
    let mut image = Image { device: device.clone(), raw, view: vk::ImageView::null(), memory: vk::DeviceMemory::null() };
    let fds = khr::external_memory_fd::Device::new(device.probe.instance(), &device.raw);
    let requirements = unsafe { device.raw.get_image_memory_requirements(raw) };
    let aspect = vk::ImageAspectFlags::COLOR;
    if !device.drm_modifiers {
        let subresource = vk::ImageSubresource::default().aspect_mask(aspect);
        let layout = unsafe { device.raw.get_image_subresource_layout(raw, subresource) };
        if layout.row_pitch != frame.row_pitch || layout.offset != frame.offset {
            return Err(VulkanError::Invalid("the DMA-BUF pitch differs from the device's linear image layout"));
        }
    }
    let mut fd_info = vk::MemoryFdPropertiesKHR::default();
    // SAFETY: The file descriptor is open and belongs to DMA-BUF.
    unsafe { fds.get_memory_fd_properties(handle_type, frame.fd.as_raw_fd(), &mut fd_info) }?;
    let mut import = vk::ImportMemoryFdInfoKHR::default().handle_type(handle_type).fd(frame.fd.as_raw_fd());
    let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(raw);
    let allocate = vk::MemoryAllocateInfo::default()
        .allocation_size(requirements.size)
        .memory_type_index(device.memory_type(requirements.memory_type_bits & fd_info.memory_type_bits, vk::MemoryPropertyFlags::empty())?)
        .push_next(&mut import)
        .push_next(&mut dedicated);
    // SAFETY: The compatible dedicated import takes descriptor ownership on success.
    image.memory = unsafe { device.raw.allocate_memory(&allocate, None) }?;
    let _transferred = frame.fd.into_raw_fd();
    unsafe { device.raw.bind_image_memory(raw, image.memory, 0) }?;
    image.view = memory::image_view(device, raw, format, aspect)?;

    let mut commands = Commands::new(device)?;
    let command = commands.begin()?;
    let release = (vk::ImageLayout::GENERAL, vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE);
    let sample =
        (vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL, vk::PipelineStageFlags2::FRAGMENT_SHADER, vk::AccessFlags2::SHADER_SAMPLED_READ);
    let ownership = [memory::image_barrier(raw, aspect, release, sample)
        .src_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
        .dst_queue_family_index(device.adapter.queue_family)];
    // SAFETY: The producer released external ownership before the import. The queue acquires it for sampling.
    unsafe { device.raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&ownership)) };
    commands.end()?;
    context.submit(command, None)?.wait()?;
    Ok(ExternalTextureHandle::new(ExternalTextureKind::Vulkan, (extent.width, extent.height), Arc::new(image)))
}
