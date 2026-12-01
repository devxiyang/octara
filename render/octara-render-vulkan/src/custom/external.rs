//! Modifier-aware, fenced imports of Linux DMA-BUF image generations.

use crate::{device::Device, ring::Frame};
use ash::{khr, vk};
use octara_model::image::{ExternalTextureHandle, ExternalTextureKind};
use std::{
    num::NonZeroU64,
    os::fd::{AsRawFd, IntoRawFd, OwnedFd},
    sync::Arc,
};

const DMA_BUF: vk::ExternalMemoryHandleTypeFlags = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
const OPAQUE_FD: vk::ExternalSemaphoreHandleTypeFlags = vk::ExternalSemaphoreHandleTypeFlags::OPAQUE_FD;
const USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::SAMPLED;

/// One packed color plane published through a DMA-BUF descriptor.
pub struct DmaBufImage {
    pub fd: OwnedFd,
    pub extent: [u32; 2],
    pub format: vk::Format,
    pub modifier: u64,
    pub offset: vk::DeviceSize,
    pub row_pitch: vk::DeviceSize,
    pub allocation_size: vk::DeviceSize,
}

/// A point on a Vulkan timeline exported as an opaque file descriptor.
pub struct DmaBufTimeline {
    pub fd: OwnedFd,
    pub value: NonZeroU64,
}

/// Imports one immutable producer generation with zero transfers through the CPU.
///
/// The renderer waits on `ready` before sampling. If a retirement timeline is
/// supplied, Octara signals its value after the last handle and graphics lease
/// have been released. Publish a new handle when rotating producer buffers.
///
/// # Safety
///
/// The file descriptors must be exported by a compatible physical device and
/// describe the supplied layout. The producer must release the image to the
/// external queue family in `GENERAL` layout before signaling `ready`, keep
/// the storage immutable until retirement, and reserve the retirement value
/// exclusively for Octara on a separate timeline. An image participating in
/// multiple aliasing imports may only be reused after all those imports retire.
pub unsafe fn external_texture_from_dma_buf(
    device: &Arc<Device>,
    image: DmaBufImage,
    ready: DmaBufTimeline,
    retirement: Option<DmaBufTimeline>,
) -> Result<ExternalTextureHandle, String> {
    let caps = device.capabilities();
    if !caps.dma_buf || !caps.external_semaphore_fd {
        return Err("The Vulkan device cannot import DMA-BUF images with timeline file descriptors".into());
    }
    let [width, height] = image.extent;
    validate_description(&image)?;
    let requires_dedicated = validate_image_support(device, &image)?;
    validate_timeline_support(device)?;
    let mut imported = Imported::new(device.clone());
    // SAFETY: The caller supplies a compatible external allocation and timeline ownership.
    unsafe {
        imported.image(&image, requires_dedicated)?;
        imported.ready = Some(Timeline::import(device, ready)?);
        imported.retirement = retirement.map(|timeline| Timeline::import(device, timeline)).transpose()?;
    }
    // The imported duplicate belongs to Vulkan. The original closes here.
    let handle = ExternalTextureHandle::new(ExternalTextureKind::Vulkan, (width, height), Arc::new(imported));
    handle.publish_frame(NonZeroU64::MIN);
    Ok(handle)
}

fn validate_description(image: &DmaBufImage) -> Result<(), String> {
    let pixel = match image.format {
        vk::Format::R8G8B8A8_UNORM | vk::Format::R8G8B8A8_SRGB | vk::Format::B8G8R8A8_UNORM | vk::Format::B8G8R8A8_SRGB => 4,
        vk::Format::R16G16B16A16_SFLOAT => 8,
        _ => return Err("Octara requires a packed RGB Vulkan DMA-BUF format".into()),
    };
    let [width, height] = image.extent.map(u64::from);
    if width == 0 || height == 0 || image.row_pitch < width * pixel || image.allocation_size == 0 || image.offset >= image.allocation_size {
        return Err("Invalid Vulkan DMA-BUF plane description".into());
    }
    Ok(())
}

fn validate_image_support(device: &Device, image: &DmaBufImage) -> Result<bool, String> {
    let instance = device.instance().raw();
    let physical = device.physical();
    let mut count = vk::DrmFormatModifierPropertiesListEXT::default();
    // SAFETY: The instance owns the physical device and writes the modifier count to a live struct.
    unsafe {
        instance.get_physical_device_format_properties2(physical, image.format, &mut vk::FormatProperties2::default().push_next(&mut count))
    };
    let mut properties = vec![vk::DrmFormatModifierPropertiesEXT::default(); count.drm_format_modifier_count as usize];
    let mut list = vk::DrmFormatModifierPropertiesListEXT::default().drm_format_modifier_properties(&mut properties);
    // SAFETY: The list contains a writable array of the advertised size.
    unsafe {
        instance.get_physical_device_format_properties2(physical, image.format, &mut vk::FormatProperties2::default().push_next(&mut list))
    };
    let supported = properties.iter().any(|m| {
        m.drm_format_modifier == image.modifier
            && m.drm_format_modifier_plane_count == 1
            && m.drm_format_modifier_tiling_features
                .contains(vk::FormatFeatureFlags::SAMPLED_IMAGE | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR)
    });
    if !supported {
        return Err("Unsupported single-plane Vulkan DMA-BUF modifier".into());
    }
    let mut drm = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
        .drm_format_modifier(image.modifier)
        .sharing_mode(vk::SharingMode::EXCLUSIVE);
    let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default().handle_type(DMA_BUF);
    let info = vk::PhysicalDeviceImageFormatInfo2::default()
        .format(image.format)
        .ty(vk::ImageType::TYPE_2D)
        .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
        .usage(USAGE)
        .push_next(&mut drm)
        .push_next(&mut external);
    let mut memory = vk::ExternalImageFormatProperties::default();
    let mut response = vk::ImageFormatProperties2::default().push_next(&mut memory);
    // SAFETY: The extension structures match the DMA-BUF image parameters.
    unsafe { instance.get_physical_device_image_format_properties2(physical, &info, &mut response) }
        .map_err(|e| format!("Unsupported Vulkan DMA-BUF image: {e}"))?;
    let extent = response.image_format_properties.max_extent;
    let features = memory.external_memory_properties.external_memory_features;
    if !features.contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE) || image.extent[0] > extent.width || image.extent[1] > extent.height {
        return Err("The Vulkan DMA-BUF image cannot be imported".into());
    }
    Ok(features.contains(vk::ExternalMemoryFeatureFlags::DEDICATED_ONLY))
}

fn validate_timeline_support(device: &Device) -> Result<(), String> {
    let mut timeline = vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
    let info = vk::PhysicalDeviceExternalSemaphoreInfo::default().handle_type(OPAQUE_FD).push_next(&mut timeline);
    let mut properties = vk::ExternalSemaphoreProperties::default();
    // SAFETY: The semaphore properties belong to this instance's live physical device.
    unsafe { device.instance().raw().get_physical_device_external_semaphore_properties(device.physical(), &info, &mut properties) };
    properties
        .external_semaphore_features
        .contains(vk::ExternalSemaphoreFeatureFlags::IMPORTABLE)
        .then_some(())
        .ok_or_else(|| "The Vulkan driver cannot import an opaque timeline semaphore".into())
}

struct Timeline {
    device: Arc<Device>,
    raw: vk::Semaphore,
    value: NonZeroU64,
}

impl Timeline {
    unsafe fn import(device: &Arc<Device>, source: DmaBufTimeline) -> Result<Self, String> {
        let mut timeline = vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
        let info = vk::SemaphoreCreateInfo::default().push_next(&mut timeline);
        // SAFETY: A core Vulkan timeline semaphore has initial value zero until imported.
        let raw = unsafe { device.raw().create_semaphore(&info, None) }.map_err(|e| format!("Could not create Vulkan timeline: {e}"))?;
        let result = Self { raw, device: device.clone(), value: source.value };
        let loader = khr::external_semaphore_fd::Device::new(device.instance().raw(), device.raw());
        let fd = vk::ImportSemaphoreFdInfoKHR::default().semaphore(raw).handle_type(OPAQUE_FD).fd(source.fd.as_raw_fd());
        // SAFETY: The producer supplied an opaque Vulkan timeline FD from a compatible device.
        unsafe { loader.import_semaphore_fd(&fd) }.map_err(|e| format!("Could not import Vulkan timeline file descriptor: {e}"))?;
        let _ = source.fd.into_raw_fd();
        Ok(result)
    }
}

impl Drop for Timeline {
    fn drop(&mut self) {
        // SAFETY: Frames retain their image owners through execution.
        unsafe { self.device.raw().destroy_semaphore(self.raw, None) };
    }
}

struct Imported {
    device: Arc<Device>,
    image: vk::Image,
    view: vk::ImageView,
    memory: vk::DeviceMemory,
    ready: Option<Timeline>,
    retirement: Option<Timeline>,
}

impl Imported {
    fn new(device: Arc<Device>) -> Self {
        Self {
            device,
            image: vk::Image::null(),
            view: vk::ImageView::null(),
            memory: vk::DeviceMemory::null(),
            ready: None,
            retirement: None,
        }
    }

    unsafe fn image(&mut self, source: &DmaBufImage, requires_dedicated: bool) -> Result<(), String> {
        let raw = self.device.raw();
        let plane = [vk::SubresourceLayout::default().offset(source.offset).row_pitch(source.row_pitch)];
        let mut drm = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default().drm_format_modifier(source.modifier).plane_layouts(&plane);
        let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(DMA_BUF);
        let [width, height] = source.extent;
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(source.format)
            .extent(vk::Extent3D { width, height, depth: 1 })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(USAGE)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut drm)
            .push_next(&mut external);
        // SAFETY: The modifier and format passed explicit capability checks.
        self.image = unsafe { raw.create_image(&info, None) }.map_err(|e| format!("Could not create a Vulkan DMA-BUF image: {e}"))?;
        // Duplicate the FD so fallible setup after successful allocation never closes an imported descriptor.
        let fd = source.fd.try_clone().map_err(|e| format!("Could not duplicate the DMA-BUF descriptor: {e}"))?;
        let loader = khr::external_memory_fd::Device::new(self.device.instance().raw(), raw);
        let mut properties = vk::MemoryFdPropertiesKHR::default();
        // SAFETY: The owned descriptor is a DMA-BUF according to the import contract.
        unsafe { loader.get_memory_fd_properties(DMA_BUF, fd.as_raw_fd(), &mut properties) }
            .map_err(|e| format!("Could not query Vulkan DMA-BUF memory: {e}"))?;
        let mut dedicated_requirement = vk::MemoryDedicatedRequirements::default();
        let mut response = vk::MemoryRequirements2::default().push_next(&mut dedicated_requirement);
        let request = vk::ImageMemoryRequirementsInfo2::default().image(self.image);
        // SAFETY: The image belongs to this device.
        unsafe { raw.get_image_memory_requirements2(&request, &mut response) };
        let required = response.memory_requirements;
        let mask = required.memory_type_bits & properties.memory_type_bits;
        let memory_type = self
            .device
            .memory_type(mask, vk::MemoryPropertyFlags::empty(), vk::MemoryPropertyFlags::DEVICE_LOCAL)
            .ok_or("No compatible Vulkan DMA-BUF memory type")?;
        if source.allocation_size < required.size {
            return Err("The Vulkan DMA-BUF allocation is smaller than the image".into());
        }
        let mut import = vk::ImportMemoryFdInfoKHR::default().handle_type(DMA_BUF).fd(fd.as_raw_fd());
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(self.image);
        let mut alloc = vk::MemoryAllocateInfo::default().memory_type_index(memory_type).push_next(&mut import);
        alloc = if requires_dedicated || dedicated_requirement.requires_dedicated_allocation == vk::TRUE {
            alloc.allocation_size(required.size).push_next(&mut dedicated)
        } else {
            alloc.allocation_size(source.allocation_size)
        };
        // SAFETY: The driver confirmed the external allocation's memory type and image compatibility.
        self.memory = unsafe { raw.allocate_memory(&alloc, None) }.map_err(|e| format!("Could not import Vulkan DMA-BUF memory: {e}"))?;
        let _ = fd.into_raw_fd();
        let view = vk::ImageViewCreateInfo::default()
            .image(self.image)
            .view_type(vk::ImageViewType::TYPE_2D)
            .format(source.format)
            .subresource_range(range());
        // SAFETY: All handles were allocated on this device using compatible requirements.
        unsafe {
            raw.bind_image_memory(self.image, self.memory, 0).map_err(|e| format!("Could not bind Vulkan DMA-BUF memory: {e}"))?;
            self.view = raw.create_image_view(&view, None).map_err(|e| format!("Could not create Vulkan DMA-BUF view: {e}"))?;
        }
        Ok(())
    }
}

impl Drop for Imported {
    fn drop(&mut self) {
        let raw = self.device.raw();
        // SAFETY: Frame ownership outlives every read and an incomplete allocation has null handles.
        unsafe {
            raw.destroy_image_view(self.view, None);
            raw.destroy_image(self.image, None);
            raw.free_memory(self.memory, None);
            if let Some(done) = &self.retirement {
                let info = vk::SemaphoreSignalInfo::default().semaphore(done.raw).value(done.value.get());
                let _ = raw.signal_semaphore(&info);
            }
        }
    }
}

pub(crate) struct FrameTextures(Vec<Option<Arc<Imported>>>);

impl FrameTextures {
    pub(crate) fn new(device: &Arc<Device>, handles: &[ExternalTextureHandle]) -> Self {
        Self(
            handles
                .iter()
                .map(|handle| handle.downcast_ref::<Arc<Imported>>().filter(|image| Arc::ptr_eq(&image.device, device)).cloned())
                .collect(),
        )
    }

    pub(crate) fn view(&self, index: usize) -> Option<vk::ImageView> {
        self.0.get(index)?.as_ref().map(|image| image.view)
    }

    fn unique(&self) -> impl Iterator<Item = &Arc<Imported>> {
        self.0.iter().enumerate().filter_map(|(index, image)| {
            let image = image.as_ref()?;
            (!self.0[..index].iter().flatten().any(|old| Arc::ptr_eq(old, image))).then_some(image)
        })
    }

    pub(crate) fn acquire(&self, frame: &mut Frame<'_>) -> Vec<vk::SemaphoreSubmitInfo<'static>> {
        let mut waits = Vec::<vk::SemaphoreSubmitInfo<'static>>::new();
        for image in self.unique() {
            frame.retain(image.clone());
            let ready = image.ready.as_ref().expect("imported timeline");
            waits.push(
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(ready.raw)
                    .value(ready.value.get())
                    .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
            );
            transfer(frame.command(), image, true);
        }
        waits
    }

    pub(crate) fn release(&self, frame: &Frame<'_>) {
        for image in self.unique() {
            transfer(frame.command(), image, false);
        }
    }
}

fn range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(1).layer_count(1)
}

fn transfer(command: vk::CommandBuffer, image: &Imported, acquire: bool) {
    let mut family = [vk::QUEUE_FAMILY_EXTERNAL, image.device.queue_family()];
    let mut stages = [vk::PipelineStageFlags2::NONE, vk::PipelineStageFlags2::FRAGMENT_SHADER];
    let mut access = [vk::AccessFlags2::NONE, vk::AccessFlags2::SHADER_SAMPLED_READ];
    if !acquire {
        family.reverse();
        stages.reverse();
        access.reverse();
    }
    let barrier = [vk::ImageMemoryBarrier2::default()
        .image(image.image)
        .subresource_range(range())
        .src_queue_family_index(family[0])
        .dst_queue_family_index(family[1])
        .old_layout(vk::ImageLayout::GENERAL)
        .new_layout(vk::ImageLayout::GENERAL)
        .src_stage_mask(stages[0])
        .dst_stage_mask(stages[1])
        .src_access_mask(access[0])
        .dst_access_mask(access[1])];
    let shader = crate::texture::Access::FRAGMENT_READ;
    let general = crate::texture::Access { layout: vk::ImageLayout::GENERAL, ..shader };
    // SAFETY: The image lives through the frame and the producer synchronized the external ownership operation.
    // Both ownership endpoints use GENERAL, so the producer need not know the consumer's sampling layout.
    unsafe {
        if !acquire {
            crate::texture::barrier(&image.device, command, image.image, range(), shader, general);
        }
        image.device.raw().cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&barrier));
        if acquire {
            crate::texture::barrier(&image.device, command, image.image, range(), general, shader);
        }
    }
}
