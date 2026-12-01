use super::{Acquire, Acquired, Handle, Surface};
use crate::device::Device;
use ash::{google, khr, vk};
use octara_render::OutputColor;
use std::sync::{Arc, Mutex, OnceLock};

pub(super) const IN_FLIGHT: usize = 2;

#[derive(Default)]
pub(super) struct State {
    pub(super) fences_held: [bool; IN_FLIGHT],
    pub(super) checked_out: usize,
    pub(super) stale: bool,
    last_present_id: u64,
    completed_present_id: u64,
}

pub(super) struct Swapchain {
    pub(super) device: Arc<Device>,
    _surface: Arc<Handle>,
    functions: khr::swapchain::Device,
    present_wait: Option<khr::present_wait::Device>,
    display_timing: Option<google::display_timing::Device>,
    pub(super) raw: vk::SwapchainKHR,
    pub(super) format: vk::Format,
    pub(super) color: OutputColor,
    pub(super) extent: vk::Extent2D,
    pub(super) usage: vk::ImageUsageFlags,
    pub(super) images: Vec<SwapImage>,
    pub(super) fences: [vk::Fence; IN_FLIGHT],
    pub(super) state: Mutex<State>,
    image_limit: usize,
}

pub(super) struct SwapImage {
    pub(super) image: vk::Image,
    pub(super) view: vk::ImageView,
    pub(super) rendered: vk::Semaphore,
}

impl Swapchain {
    pub(super) fn new(
        device: Arc<Device>,
        surface: Arc<Handle>,
        [width, height]: [u32; 2],
        transparent: bool,
        old: vk::SwapchainKHR,
    ) -> Result<Self, String> {
        let instance = device.instance().raw();
        let raw = device.raw();
        let physical = device.physical();
        // SAFETY: Both the surface and physical device share this instance.
        let caps = device.check("query surface capabilities", unsafe {
            surface.functions.get_physical_device_surface_capabilities(physical, surface.raw)
        })?;
        // SAFETY: Both the surface and physical device share this instance.
        let formats = device
            .check("query surface formats", unsafe { surface.functions.get_physical_device_surface_formats(physical, surface.raw) })?;
        let format = formats
            .into_iter()
            .find(|format| {
                format.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR
                    && matches!(format.format, vk::Format::B8G8R8A8_SRGB | vk::Format::R8G8B8A8_SRGB)
            })
            .ok_or("The Vulkan surface has no sRGB RGBA or BGRA format")?;
        let extent = if caps.current_extent.width == u32::MAX {
            vk::Extent2D {
                width: width.clamp(caps.min_image_extent.width, caps.max_image_extent.width),
                height: height.clamp(caps.min_image_extent.height, caps.max_image_extent.height),
            }
        } else {
            caps.current_extent
        };
        if extent.width == 0 || extent.height == 0 {
            return Err("The Vulkan surface is suspended".into());
        }
        let (alpha, color) =
            alpha_mode(transparent, caps.supported_composite_alpha).ok_or("The Vulkan surface has no supported alpha mode")?;
        let image_count = caps.min_image_count.saturating_add(1);
        let image_count = if caps.max_image_count == 0 { image_count } else { image_count.min(caps.max_image_count) };
        let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT
            | (caps.supported_usage_flags & (vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST));
        if !caps.supported_usage_flags.contains(usage) {
            return Err("The Vulkan surface cannot be used as a color attachment".into());
        }
        let info = vk::SwapchainCreateInfoKHR::default()
            .surface(surface.raw)
            .min_image_count(image_count)
            .image_format(format.format)
            .image_color_space(format.color_space)
            .image_extent(extent)
            .image_array_layers(1)
            .image_usage(usage)
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
            .pre_transform(caps.current_transform)
            .composite_alpha(alpha)
            .present_mode(vk::PresentModeKHR::FIFO)
            .clipped(true)
            .old_swapchain(old);
        let functions = khr::swapchain::Device::new(instance, raw);
        let present_wait = device.capabilities().present_wait.then(|| khr::present_wait::Device::new(instance, raw));
        let display_timing = device.capabilities().display_timing.then(|| google::display_timing::Device::new(instance, raw));
        // SAFETY: Surface parameters were selected from the device's advertised capabilities.
        let handle = device.check("create swapchain", unsafe { functions.create_swapchain(&info, None) })?;
        let mut chain = Self {
            device,
            _surface: surface,
            functions,
            present_wait,
            display_timing,
            raw: handle,
            format: format.format,
            color,
            extent,
            usage,
            images: Vec::new(),
            fences: [vk::Fence::null(); IN_FLIGHT],
            state: Mutex::default(),
            image_limit: 0,
        };
        chain.create_acquire_resources(caps.min_image_count)?;
        Ok(chain)
    }

    fn create_acquire_resources(&mut self, min_images: u32) -> Result<(), String> {
        let raw = self.device.raw();
        // SAFETY: The swapchain was created on this device and the images remain WSI-owned.
        let images = self.device.check("enumerate swapchain images", unsafe { self.functions.get_swapchain_images(self.raw) })?;
        self.image_limit = (images.len() + 1).saturating_sub(min_images as usize).min(IN_FLIGHT);
        let color_range = vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(1).layer_count(1);
        for image in images {
            let info = vk::ImageViewCreateInfo::default()
                .image(image)
                .format(self.format)
                .view_type(vk::ImageViewType::TYPE_2D)
                .subresource_range(color_range);
            // SAFETY: Each swapchain image has one layer and mip, and uses the selected format.
            let view = self.device.check("create swapchain image view", unsafe { raw.create_image_view(&info, None) })?;
            self.images.push(SwapImage { image, view, rendered: vk::Semaphore::null() });
            // SAFETY: Each image owns one binary semaphore recycled after it is reacquired.
            let rendered = self
                .device
                .check("create presentation semaphore", unsafe { raw.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) })?;
            self.images.last_mut().expect("new image").rendered = rendered;
        }
        for fence in &mut self.fences {
            // SAFETY: These fences begin unsignaled and own no pending work.
            *fence = self.device.check("create acquire fence", unsafe { raw.create_fence(&vk::FenceCreateInfo::default(), None) })?;
        }
        Ok(())
    }

    pub(super) fn acquire(self: &Arc<Self>, surface: &Arc<Surface>) -> Acquire {
        let mut state = self.state.lock().expect("Vulkan swapchain state");
        if self.device.is_lost() {
            return Acquire::Lost;
        }
        if state.stale {
            return Acquire::Reconfigure;
        }
        if state.checked_out == self.image_limit {
            return Acquire::Retry;
        }
        if let Some(wait) = &self.present_wait {
            let previous = state.last_present_id.saturating_sub((IN_FLIGHT - 1) as u64);
            if previous > state.completed_present_id {
                // SAFETY: This ID was assigned by a successful presentation on this live swapchain.
                match unsafe { wait.wait_for_present(self.raw, previous, 0) } {
                    Ok(()) => state.completed_present_id = previous,
                    Err(vk::Result::TIMEOUT | vk::Result::NOT_READY) => return Acquire::Retry,
                    Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                        state.stale = true;
                        return Acquire::Reconfigure;
                    }
                    Err(error) => return self.lost_on("wait for presentation", error),
                }
            }
        }
        let Some(fence_slot) = state.fences_held.iter().position(|held| !held) else { return Acquire::Retry };
        let fence = self.fences[fence_slot];
        // SAFETY: An unheld fence has no outstanding acquisition operations.
        if let Err(error) = unsafe { self.device.raw().reset_fences(&[fence]) } {
            return self.lost_on("reset acquire fence", error);
        }
        // SAFETY: The state serializes WSI operations. Zero timeout never blocks the UI thread.
        match unsafe { self.functions.acquire_next_image(self.raw, 0, vk::Semaphore::null(), fence) } {
            Ok((image_index, suboptimal)) => {
                state.fences_held[fence_slot] = true;
                state.checked_out += 1;
                Acquire::Ready(Acquired {
                    surface: surface.clone(),
                    chain: self.clone(),
                    image_index,
                    fence_slot,
                    ready: OnceLock::new(),
                    suboptimal,
                    submitted: false,
                    presented: false,
                })
            }
            Err(vk::Result::TIMEOUT | vk::Result::NOT_READY) => Acquire::Retry,
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                state.stale = true;
                Acquire::Reconfigure
            }
            Err(error) => self.lost_on("acquire swapchain image", error),
        }
    }

    fn lost_on(&self, operation: &str, error: vk::Result) -> Acquire {
        let _ = self.device.check::<()>(operation, Err(error));
        Acquire::Lost
    }

    pub(super) fn present(&self, image: u32) -> Result<bool, String> {
        let mut state = self.state.lock().expect("Vulkan swapchain state");
        let id = state.last_present_id.checked_add(1).ok_or("Vulkan presentation IDs exhausted")?;
        let wait = [self.images[image as usize].rendered];
        let swapchains = [self.raw];
        let images = [image];
        let ids = [id];
        let times = [vk::PresentTimeGOOGLE { present_id: id as u32, desired_present_time: 0 }];
        let mut present_id = vk::PresentIdKHR::default().present_ids(&ids);
        let mut present_times = vk::PresentTimesInfoGOOGLE::default().times(&times);
        let mut info = vk::PresentInfoKHR::default().wait_semaphores(&wait).swapchains(&swapchains).image_indices(&images);
        if self.device.capabilities().present_id {
            info = info.push_next(&mut present_id);
        }
        if self.display_timing.is_some() {
            info = info.push_next(&mut present_times);
        }
        // SAFETY: The drawable's submission will signal its image's presentation semaphore.
        let result = self.device.with_queue(|queue| unsafe { self.functions.queue_present(queue, &info) });
        match result {
            Ok(suboptimal) => {
                state.last_present_id = id;
                state.stale |= suboptimal;
                Ok(true)
            }
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                state.stale = true;
                Ok(false)
            }
            Err(error) => self.device.check("present swapchain image", Err(error)),
        }
    }

    pub(super) fn presentation_time_ns(&self) -> Result<Option<u64>, String> {
        let Some(timing) = &self.display_timing else { return Ok(None) };
        let _state = self.state.lock().expect("Vulkan swapchain state");
        // SAFETY: WSI access is serialized and the timing extension is enabled.
        let records = self.device.check("query display timing", unsafe { timing.get_past_presentation_timing(self.raw) })?;
        Ok(records.iter().map(|record| record.actual_present_time).max())
    }
}

impl Drop for Swapchain {
    fn drop(&mut self) {
        let raw = self.device.raw();
        let state = self.state.get_mut().expect("Vulkan swapchain state");
        for (fence, held) in self.fences.into_iter().zip(state.fences_held) {
            if held {
                // SAFETY: The fence is still owned by a WSI acquisition abandoned before rendering.
                let _ = self.device.check("retire swapchain acquire fence", unsafe { raw.wait_for_fences(&[fence], true, u64::MAX) });
            }
        }
        let _ = self.device.idle();
        // SAFETY: Acquire fences and queue idle complete all image users before destruction.
        unsafe {
            for image in &self.images {
                raw.destroy_semaphore(image.rendered, None);
                raw.destroy_image_view(image.view, None);
            }
            for fence in self.fences {
                raw.destroy_fence(fence, None);
            }
            self.functions.destroy_swapchain(self.raw, None);
        }
    }
}

fn alpha_mode(transparent: bool, available: vk::CompositeAlphaFlagsKHR) -> Option<(vk::CompositeAlphaFlagsKHR, OutputColor)> {
    let premultiplied = (vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED, OutputColor::SrgbPremultiplied);
    let straight = (vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED, OutputColor::SrgbStraight);
    let opaque = (vk::CompositeAlphaFlagsKHR::OPAQUE, OutputColor::SrgbOpaque);
    (if transparent { [premultiplied, straight, opaque] } else { [opaque, premultiplied, straight] })
        .into_iter()
        .find(|&(mode, _)| available.contains(mode))
}
