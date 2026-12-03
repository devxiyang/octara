use crate::{
    GpuContext, VulkanError,
    context::Commands,
    memory::{self, Image},
};
use ash::{khr, vk};
use octara_core::model::image::{ExternalTextureHandle, ExternalTextureKind};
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
    let mut image = Image::unbound(device, raw, 1);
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

/// Format of the two color planes in a shared DMA-BUF allocation.
#[derive(Clone, Copy)]
pub enum DmaBufVideoFormat {
    Nv12,
    P010,
}

/// Offset and row stride of one plane within the producer's allocation.
#[derive(Clone, Copy)]
pub struct DmaBufPlane {
    pub offset: u64,
    pub row_pitch: u64,
}

/// A synchronized video frame whose two planes share one allocation.
pub struct DmaBufVideoFrame {
    pub fd: OwnedFd,
    pub size: [u32; 2],
    pub format: DmaBufVideoFormat,
    pub drm_modifier: u64,
    pub planes: [DmaBufPlane; 2],
    pub color: octara_core::model::image::VideoColor,
}

pub(crate) struct PlanarImage {
    image: Image,
    pub(crate) views: [vk::ImageView; 2],
    pub(crate) color: octara_core::model::image::VideoColor,
    pub(crate) ten_bit: bool,
}

impl PlanarImage {
    pub(crate) fn device(&self) -> &Arc<crate::context::Device> {
        &self.image.device
    }
}

impl Drop for PlanarImage {
    fn drop(&mut self) {
        // SAFETY: Submitted frame leases keep the plane views alive until their readers retire.
        for view in self.views {
            unsafe { self.image.device.raw.destroy_image_view(view, None) };
        }
    }
}

/// Imports native luma and chroma plane views without copying the producer allocation.
///
/// # Safety
///
/// The producer must transfer ownership of genuine DMA-BUF memory with the given layout,
/// pixel format and modifier. Producer writes must retire before import, and the producer
/// must keep the image immutable until all submitted frames holding the handle retire.
pub unsafe fn import_video_dma_buf(context: &Arc<GpuContext>, frame: DmaBufVideoFrame) -> Result<ExternalTextureHandle, VulkanError> {
    let device = &context.device;
    if !device.dma_buf {
        return Err(VulkanError::Invalid("this Vulkan device does not support DMA-BUF memory imports"));
    }
    if frame.size.contains(&0) || frame.size.iter().any(|&size| size > device.limits.max_image_dimension2_d) {
        return Err(VulkanError::Invalid("the DMA-BUF video extent is invalid"));
    }
    if !device.drm_modifiers && frame.drm_modifier != 0 {
        return Err(VulkanError::Invalid("this Vulkan device cannot import the requested DRM video modifier"));
    }
    let [width, height] = frame.size;
    let ten_bit = matches!(frame.format, DmaBufVideoFormat::P010);
    let (format, views, bytes) = if ten_bit {
        (vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16, [vk::Format::R10X6_UNORM_PACK16, vk::Format::R10X6G10X6_UNORM_2PACK16], 2)
    } else {
        (vk::Format::G8_B8R8_2PLANE_420_UNORM, [vk::Format::R8_UNORM, vk::Format::R8G8_UNORM], 1)
    };
    if frame.planes[0].row_pitch < u64::from(width) * bytes || frame.planes[1].row_pitch < u64::from(width.div_ceil(2)) * bytes * 2 {
        return Err(VulkanError::Invalid("the DMA-BUF video plane pitches are invalid"));
    }

    let handle_type = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
    let tiling = if device.drm_modifiers { vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT } else { vk::ImageTiling::LINEAR };
    let flags = vk::ImageCreateFlags::MUTABLE_FORMAT;
    let usage = vk::ImageUsageFlags::SAMPLED;
    let mut external_properties = vk::ExternalImageFormatProperties::default();
    let mut output = vk::ImageFormatProperties2::default().push_next(&mut external_properties);
    let mut external_format = vk::PhysicalDeviceExternalImageFormatInfo::default().handle_type(handle_type);
    let mut modifier_query = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
        .drm_format_modifier(frame.drm_modifier)
        .sharing_mode(vk::SharingMode::EXCLUSIVE);
    let query = vk::PhysicalDeviceImageFormatInfo2::default()
        .format(format)
        .ty(vk::ImageType::TYPE_2D)
        .usage(usage)
        .tiling(tiling)
        .flags(flags)
        .push_next(&mut external_format);
    let query = if device.drm_modifiers { query.push_next(&mut modifier_query) } else { query };
    // SAFETY: The external format query and its output chain remain alive.
    unsafe { device.probe.instance().get_physical_device_image_format_properties2(device.adapter.physical_device, &query, &mut output) }?;
    if !external_properties.external_memory_properties.external_memory_features.contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE) {
        return Err(VulkanError::Invalid("the Vulkan device cannot sample this DMA-BUF video format"));
    }

    let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(handle_type);
    let layouts = frame.planes.map(|plane| vk::SubresourceLayout::default().offset(plane.offset).row_pitch(plane.row_pitch));
    let mut modifier =
        vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default().drm_format_modifier(frame.drm_modifier).plane_layouts(&layouts);
    let mut compatible = vk::ImageFormatListCreateInfo::default().view_formats(&views);
    let create = vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .format(format)
        .extent(vk::Extent3D { width, height, depth: 1 })
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .tiling(tiling)
        .usage(usage)
        .flags(flags)
        .push_next(&mut external)
        .push_next(&mut compatible);
    let create = if device.drm_modifiers { create.push_next(&mut modifier) } else { create };
    // SAFETY: The producer layout was validated, and the physical-device query permits this format.
    let raw = unsafe { device.raw.create_image(&create, None) }?;
    let image = Image::unbound(device, raw, 1);
    let mut imported = PlanarImage { image, views: [vk::ImageView::null(); 2], color: frame.color, ten_bit };
    let aspects = [vk::ImageAspectFlags::PLANE_0, vk::ImageAspectFlags::PLANE_1];
    if !device.drm_modifiers {
        for (plane, aspect) in frame.planes.iter().zip(aspects) {
            let subresource = vk::ImageSubresource::default().aspect_mask(aspect);
            // SAFETY: Linear multiplanar images expose the given plane's pitch and offset.
            let layout = unsafe { device.raw.get_image_subresource_layout(raw, subresource) };
            if layout.row_pitch != plane.row_pitch || layout.offset != plane.offset {
                return Err(VulkanError::Invalid("the DMA-BUF video plane differs from this device's linear layout"));
            }
        }
    }

    let fds = khr::external_memory_fd::Device::new(device.probe.instance(), &device.raw);
    let requirements = unsafe { device.raw.get_image_memory_requirements(raw) };
    let mut fd_info = vk::MemoryFdPropertiesKHR::default();
    unsafe { fds.get_memory_fd_properties(handle_type, frame.fd.as_raw_fd(), &mut fd_info) }?;
    let mut import = vk::ImportMemoryFdInfoKHR::default().handle_type(handle_type).fd(frame.fd.as_raw_fd());
    let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(raw);
    let allocate = vk::MemoryAllocateInfo::default()
        .allocation_size(requirements.size)
        .memory_type_index(device.memory_type(requirements.memory_type_bits & fd_info.memory_type_bits, vk::MemoryPropertyFlags::empty())?)
        .push_next(&mut import)
        .push_next(&mut dedicated);
    // SAFETY: The queried memory is compatible. Vulkan consumes the FD only if allocation succeeds.
    imported.image.memory = unsafe { device.raw.allocate_memory(&allocate, None) }?;
    let _transferred = frame.fd.into_raw_fd();
    unsafe { device.raw.bind_image_memory(raw, imported.image.memory, 0) }?;
    for (index, (view_format, aspect)) in views.into_iter().zip(aspects).enumerate() {
        imported.views[index] = memory::image_view(device, raw, view_format, aspect)?;
    }

    let mut commands = Commands::new(device)?;
    let command = commands.begin()?;
    let external = (vk::ImageLayout::GENERAL, vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE);
    let sample =
        (vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL, vk::PipelineStageFlags2::FRAGMENT_SHADER, vk::AccessFlags2::SHADER_SAMPLED_READ);
    let barriers = [memory::image_barrier(raw, vk::ImageAspectFlags::COLOR, external, sample)
        .src_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
        .dst_queue_family_index(device.adapter.queue_family)];
    // SAFETY: The producer surrendered ownership of both planes before the call.
    unsafe { device.raw.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&barriers)) };
    commands.end()?;
    context.submit(command, None)?.wait()?;
    Ok(ExternalTextureHandle::new(ExternalTextureKind::Vulkan, (width, height), Arc::new(imported)))
}
