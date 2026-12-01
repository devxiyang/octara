//! Owned optimal-tiling images and explicit image accesses.

use crate::device::Device;
use ash::vk;
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct Texture(Arc<Image>);

struct Image {
    device: Arc<Device>,
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
    size: [u32; 2],
    format: vk::Format,
    range: vk::ImageSubresourceRange,
}

impl Texture {
    pub(crate) fn new(
        device: &Arc<Device>,
        size: [u32; 2],
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        aspect: vk::ImageAspectFlags,
    ) -> Result<Self, String> {
        let range = vk::ImageSubresourceRange::default().aspect_mask(aspect).level_count(1).layer_count(1);
        Self::allocate(device, size, format, usage, range, vk::ImageViewType::TYPE_2D)
    }

    pub(crate) fn array(
        device: &Arc<Device>,
        size: [u32; 2],
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        layers: u32,
        levels: u32,
    ) -> Result<Self, String> {
        let range = vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(levels).layer_count(layers);
        Self::allocate(device, size, format, usage, range, vk::ImageViewType::TYPE_2D_ARRAY)
    }

    fn allocate(
        device: &Arc<Device>,
        size: [u32; 2],
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        range: vk::ImageSubresourceRange,
        view_type: vk::ImageViewType,
    ) -> Result<Self, String> {
        let limits = &device.properties().limits;
        if size.contains(&0)
            || size.into_iter().any(|axis| axis > limits.max_image_dimension2_d)
            || !(1..=limits.max_image_array_layers).contains(&range.layer_count)
            || !(1..=u32::BITS - size[0].max(size[1]).leading_zeros()).contains(&range.level_count)
        {
            return Err(format!("Unsupported Vulkan image extent {size:?}"));
        }
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D { width: size[0], height: size[1], depth: 1 })
            .mip_levels(range.level_count)
            .array_layers(range.layer_count)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let raw = device.raw();
        // SAFETY: The dimensions and subresource counts describe a compatible 2D image.
        let image = unsafe { raw.create_image(&info, None) }.map_err(|err| format!("Could not create Vulkan image: {err}"))?;
        let mut owned =
            Image { device: device.clone(), image, memory: vk::DeviceMemory::null(), view: vk::ImageView::null(), size, format, range };
        // SAFETY: The image was created on this device and has no memory yet.
        let requirements = unsafe { raw.get_image_memory_requirements(image) };
        let memory_type = device
            .memory_type(requirements.memory_type_bits, vk::MemoryPropertyFlags::empty(), vk::MemoryPropertyFlags::DEVICE_LOCAL)
            .ok_or("No compatible Vulkan image memory type")?;
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let allocation =
            vk::MemoryAllocateInfo::default().allocation_size(requirements.size).memory_type_index(memory_type).push_next(&mut dedicated);
        // SAFETY: The requirements and dedicated allocation refer to this same image.
        unsafe {
            owned.memory = raw.allocate_memory(&allocation, None).map_err(|err| format!("Could not allocate Vulkan image: {err}"))?;
            raw.bind_image_memory(image, owned.memory, 0).map_err(|err| format!("Could not bind Vulkan image memory: {err}"))?;
            let view = vk::ImageViewCreateInfo::default().image(image).view_type(view_type).format(format).subresource_range(range);
            owned.view = raw.create_image_view(&view, None).map_err(|err| format!("Could not create Vulkan image view: {err}"))?;
        }
        Ok(Self(Arc::new(owned)))
    }

    pub(crate) fn image(&self) -> vk::Image {
        self.0.image
    }

    pub(crate) fn view(&self) -> vk::ImageView {
        self.0.view
    }

    pub(crate) fn format(&self) -> vk::Format {
        self.0.format
    }

    pub(crate) fn size(&self) -> [u32; 2] {
        self.0.size
    }

    pub(crate) fn range(&self) -> vk::ImageSubresourceRange {
        self.0.range
    }

    pub(crate) fn retain(&self) -> Arc<dyn Send + Sync> {
        self.0.clone()
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        let raw = self.device.raw();
        // SAFETY: Submission owners retain images until the queue has finished every access.
        // Handles left null by a failed allocation can be passed to Vulkan destruction calls.
        unsafe {
            raw.destroy_image_view(self.view, None);
            raw.destroy_image(self.image, None);
            raw.free_memory(self.memory, None);
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Access {
    pub(crate) layout: vk::ImageLayout,
    pub(crate) stage: vk::PipelineStageFlags2,
    pub(crate) access: vk::AccessFlags2,
}

impl Access {
    pub(crate) const UNDEFINED: Self =
        Self { layout: vk::ImageLayout::UNDEFINED, stage: vk::PipelineStageFlags2::NONE, access: vk::AccessFlags2::NONE };
    pub(crate) const COLOR_ATTACHMENT: Self = Self {
        layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        stage: vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
        access: vk::AccessFlags2::from_raw(
            vk::AccessFlags2::COLOR_ATTACHMENT_READ.as_raw() | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE.as_raw(),
        ),
    };
    pub(crate) const DEPTH_ATTACHMENT: Self = Self {
        layout: vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
        stage: vk::PipelineStageFlags2::from_raw(
            vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS.as_raw() | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS.as_raw(),
        ),
        access: vk::AccessFlags2::from_raw(
            vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ.as_raw() | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE.as_raw(),
        ),
    };
    pub(crate) const TRANSFER_SRC: Self = Self {
        layout: vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        stage: vk::PipelineStageFlags2::ALL_TRANSFER,
        access: vk::AccessFlags2::TRANSFER_READ,
    };
    pub(crate) const TRANSFER_DST: Self = Self {
        layout: vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        stage: vk::PipelineStageFlags2::ALL_TRANSFER,
        access: vk::AccessFlags2::TRANSFER_WRITE,
    };
    pub(crate) const FRAGMENT_READ: Self = Self {
        layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        stage: vk::PipelineStageFlags2::FRAGMENT_SHADER,
        access: vk::AccessFlags2::SHADER_SAMPLED_READ,
    };
    pub(crate) const PRESENT: Self =
        Self { layout: vk::ImageLayout::PRESENT_SRC_KHR, stage: vk::PipelineStageFlags2::NONE, access: vk::AccessFlags2::NONE };
}

/// Changes layout and orders accesses across the submissions on the graphics queue.
///
/// # Safety
///
/// The command buffer must be recording outside dynamic rendering on this device.
/// The caller must keep the image alive and supply the real layout and accesses of
/// the covered subresources.
pub(crate) unsafe fn barrier(
    device: &Device,
    command: vk::CommandBuffer,
    image: vk::Image,
    range: vk::ImageSubresourceRange,
    before: Access,
    after: Access,
) {
    let barrier = vk::ImageMemoryBarrier2::default()
        .src_stage_mask(before.stage)
        .src_access_mask(before.access)
        .dst_stage_mask(after.stage)
        .dst_access_mask(after.access)
        .old_layout(before.layout)
        .new_layout(after.layout)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(range);
    let info = vk::DependencyInfo::default().image_memory_barriers(std::slice::from_ref(&barrier));
    // SAFETY: The caller provides a recording command buffer and the image's subresource state.
    unsafe { device.raw().cmd_pipeline_barrier2(command, &info) };
}
