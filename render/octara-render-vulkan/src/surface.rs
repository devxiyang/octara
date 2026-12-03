use crate::{GpuContext, Probe, Submission, VulkanError, memory::image_view};
use ash::{khr, vk};
use octara_core::model::window::WindowColorSpace;
use octara_render::OutputColor;
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct Surface {
    native: Arc<NativeSurface>,
    current: Arc<Mutex<Option<Arc<Swapchain>>>>,
}

struct NativeSurface {
    probe: Arc<Probe>,
    api: khr::surface::Instance,
    raw: vk::SurfaceKHR,
}

impl Drop for NativeSurface {
    fn drop(&mut self) {
        // SAFETY: All swapchains retain their surface and are destroyed first.
        unsafe { self.api.destroy_surface(self.raw, None) };
    }
}

impl Surface {
    /// Connects a native window to the shared Vulkan instance.
    ///
    /// # Safety
    ///
    /// Both handles must stay valid until this surface and all acquired images are dropped.
    pub unsafe fn new(display: RawDisplayHandle, window: RawWindowHandle) -> Result<Self, VulkanError> {
        let probe = Probe::shared()?;
        // SAFETY: The native handle lifetime is guaranteed by the caller.
        let raw = unsafe { create_surface(&probe, display, window) }?;
        let api = khr::surface::Instance::new(probe.entry(), probe.instance());
        Ok(Self { native: Arc::new(NativeSurface { probe, api, raw }), current: Arc::default() })
    }

    pub(crate) fn probe(&self) -> &Arc<Probe> {
        &self.native.probe
    }

    pub(crate) fn supports(&self, physical: vk::PhysicalDevice, queue: u32) -> bool {
        // SAFETY: The queried physical device and surface belong to the shared instance.
        unsafe { self.native.api.get_physical_device_surface_support(physical, queue, self.native.raw) }.unwrap_or(false)
    }

    pub fn configure(
        &self,
        context: &Arc<GpuContext>,
        size: [u32; 2],
        transparent: bool,
        color_space: WindowColorSpace,
    ) -> Result<OutputColor, VulkanError> {
        if size.contains(&0) {
            return Err(VulkanError::OutOfDate);
        }
        if !Arc::ptr_eq(self.probe(), &context.device.probe)
            || !self.supports(context.device.adapter.physical_device, context.device.adapter.queue_family)
        {
            return Err(VulkanError::Invalid("the device queue cannot present this Vulkan surface"));
        }
        let mut current = self.current.lock().unwrap();
        let swapchain = Swapchain::new(context.clone(), self.native.clone(), current.as_deref(), size, transparent, color_space)?;
        let color = swapchain.color;
        *current = Some(Arc::new(swapchain));
        Ok(color)
    }

    pub fn acquire(&self) -> Result<Option<AcquiredImage>, VulkanError> {
        let current = self.current.lock().unwrap();
        let swapchain = current.as_ref().ok_or(VulkanError::OutOfDate)?;
        let mut state = swapchain.state.lock().unwrap();
        if state.invalidated {
            return Err(VulkanError::OutOfDate);
        }
        if state.acquired || state.submission.as_ref().is_some_and(|previous| !previous.is_complete()) {
            return Ok(None);
        }
        let device = &swapchain.context.device.raw;
        if state.acquire_pending {
            // SAFETY: The lock owns fence access and only a signaled fence is reset.
            if !unsafe { device.get_fence_status(swapchain.acquire_fence) }? {
                return Ok(None);
            }
            unsafe { device.reset_fences(&[swapchain.acquire_fence]) }?;
            state.acquire_pending = false;
        }
        // SAFETY: Both synchronization objects are idle. The slot's render semaphore
        // can be reused after the presentation engine releases that image.
        let (index, suboptimal) =
            match unsafe { swapchain.api.acquire_next_image(swapchain.raw, 0, swapchain.acquire, swapchain.acquire_fence) } {
                Ok(image) => image,
                Err(vk::Result::NOT_READY | vk::Result::TIMEOUT) => return Ok(None),
                Err(error) => return Err(error.into()),
            };
        state.acquire_pending = true;
        state.acquired = true;
        let release = PresentReleaseToken { swapchain: swapchain.clone(), index: index as usize, handed_back: false };
        Ok(Some(AcquiredImage { release, suboptimal, submitted: false }))
    }
}

struct Slot {
    image: vk::Image,
    view: vk::ImageView,
    render: vk::Semaphore,
}

#[derive(Default)]
struct SwapchainState {
    submission: Option<Submission>,
    acquired: bool,
    acquire_pending: bool,
    invalidated: bool,
}

struct Swapchain {
    context: Arc<GpuContext>,
    _surface: Arc<NativeSurface>,
    api: khr::swapchain::Device,
    raw: vk::SwapchainKHR,
    extent: vk::Extent2D,
    format: vk::Format,
    color: OutputColor,
    transparent: bool,
    acquire: vk::Semaphore,
    acquire_fence: vk::Fence,
    slots: Vec<Slot>,
    state: Mutex<SwapchainState>,
}

fn format_for_window(
    formats: &[vk::SurfaceFormatKHR],
    requested: WindowColorSpace,
    transparent: bool,
) -> Option<(vk::SurfaceFormatKHR, OutputColor)> {
    let choose = |space, preference: &[vk::Format]| {
        preference.iter().find_map(|&format| {
            formats
                .iter()
                .copied()
                .find(|candidate| {
                    candidate.color_space == space && (candidate.format == format || candidate.format == vk::Format::UNDEFINED)
                })
                .map(|candidate| candidate.format(format))
        })
    };
    if requested == WindowColorSpace::DisplayP3Extended {
        if let Some(format) = choose(vk::ColorSpaceKHR::EXTENDED_SRGB_LINEAR_EXT, &[vk::Format::R16G16B16A16_SFLOAT]) {
            return Some((format, OutputColor::Linear));
        }
        let p3 = [vk::Format::A2B10G10R10_UNORM_PACK32, vk::Format::R8G8B8A8_UNORM, vk::Format::B8G8R8A8_UNORM];
        if let Some(format) = choose(vk::ColorSpaceKHR::DISPLAY_P3_NONLINEAR_EXT, &p3) {
            return Some((format, OutputColor::DisplayP3Nonlinear));
        }
    }
    let srgb = [vk::Format::B8G8R8A8_SRGB, vk::Format::R8G8B8A8_SRGB];
    let color = if transparent { OutputColor::SrgbPremultiplied } else { OutputColor::SrgbOpaque };
    choose(vk::ColorSpaceKHR::SRGB_NONLINEAR, &srgb).map(|format| (format, color))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_requests_prefer_linear_then_p3_then_srgb() {
        let formats = [
            vk::SurfaceFormatKHR::default().format(vk::Format::B8G8R8A8_SRGB).color_space(vk::ColorSpaceKHR::SRGB_NONLINEAR),
            vk::SurfaceFormatKHR::default().format(vk::Format::R8G8B8A8_UNORM).color_space(vk::ColorSpaceKHR::DISPLAY_P3_NONLINEAR_EXT),
            vk::SurfaceFormatKHR::default()
                .format(vk::Format::R16G16B16A16_SFLOAT)
                .color_space(vk::ColorSpaceKHR::EXTENDED_SRGB_LINEAR_EXT),
        ];
        let request = WindowColorSpace::DisplayP3Extended;
        let selected = |count| format_for_window(&formats[..count], request, false).map(|(format, color)| (format.format, color));
        assert_eq!(selected(3), Some((vk::Format::R16G16B16A16_SFLOAT, OutputColor::Linear)));
        assert_eq!(selected(2), Some((vk::Format::R8G8B8A8_UNORM, OutputColor::DisplayP3Nonlinear)));
        assert_eq!(selected(1), Some((vk::Format::B8G8R8A8_SRGB, OutputColor::SrgbOpaque)));
        assert_eq!(format_for_window(&formats, WindowColorSpace::Srgb, true).unwrap().1, OutputColor::SrgbPremultiplied);
    }
}

impl Swapchain {
    fn new(
        context: Arc<GpuContext>,
        surface: Arc<NativeSurface>,
        previous: Option<&Self>,
        size: [u32; 2],
        transparent: bool,
        color_space: WindowColorSpace,
    ) -> Result<Self, VulkanError> {
        let physical = context.device.adapter.physical_device;
        // SAFETY: The physical device and surface belong to the same live instance.
        let caps = unsafe { surface.api.get_physical_device_surface_capabilities(physical, surface.raw) }?;
        let formats = unsafe { surface.api.get_physical_device_surface_formats(physical, surface.raw) }?;
        let (format, color) = format_for_window(&formats, color_space, transparent)
            .ok_or(VulkanError::Invalid("the Vulkan surface has no compatible color format"))?;
        let extent = if caps.current_extent.width == u32::MAX {
            vk::Extent2D {
                width: size[0].clamp(caps.min_image_extent.width, caps.max_image_extent.width),
                height: size[1].clamp(caps.min_image_extent.height, caps.max_image_extent.height),
            }
        } else {
            caps.current_extent
        };
        if extent.width == 0 || extent.height == 0 {
            return Err(VulkanError::OutOfDate);
        }
        let alpha = if transparent { vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED } else { vk::CompositeAlphaFlagsKHR::OPAQUE };
        if !caps.supported_composite_alpha.contains(alpha) {
            return Err(VulkanError::Invalid("the Vulkan surface does not support the requested alpha compositing"));
        }
        let min_images = caps.min_image_count.saturating_add(1);
        let count = if caps.max_image_count == 0 { min_images } else { min_images.min(caps.max_image_count) };
        let info = vk::SwapchainCreateInfoKHR::default()
            .surface(surface.raw)
            .min_image_count(count)
            .image_format(format.format)
            .image_color_space(format.color_space)
            .image_extent(extent)
            .image_array_layers(1)
            .image_usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
            .pre_transform(caps.current_transform)
            .composite_alpha(alpha)
            .present_mode(vk::PresentModeKHR::FIFO)
            .clipped(true)
            .old_swapchain(
                previous
                    .filter(|previous| Arc::ptr_eq(&previous.context, &context))
                    .map_or(vk::SwapchainKHR::null(), |previous| previous.raw),
            );
        let api = khr::swapchain::Device::new(context.device.probe.instance(), &context.device.raw);
        // SAFETY: Creation parameters are supported by the surface and the context enabled this extension.
        let raw = unsafe { api.create_swapchain(&info, None) }?;
        let mut result = Self {
            context,
            _surface: surface,
            api,
            raw,
            extent,
            format: format.format,
            color,
            transparent,
            acquire: vk::Semaphore::null(),
            acquire_fence: vk::Fence::null(),
            slots: Vec::new(),
            state: Mutex::default(),
        };
        let device = &result.context.device;
        let semaphore = vk::SemaphoreCreateInfo::default();
        // SAFETY: Swapchain and device live throughout initialization. The guard owns all partial resources.
        result.acquire = unsafe { device.raw.create_semaphore(&semaphore, None) }?;
        result.acquire_fence = unsafe { device.raw.create_fence(&vk::FenceCreateInfo::default(), None) }?;
        for image in unsafe { result.api.get_swapchain_images(raw) }? {
            let view = image_view(device, image, format.format, vk::ImageAspectFlags::COLOR)?;
            result.slots.push(Slot { image, view, render: vk::Semaphore::null() });
            result.slots.last_mut().unwrap().render = unsafe { device.raw.create_semaphore(&semaphore, None) }?;
        }
        Ok(result)
    }
}

impl Drop for Swapchain {
    fn drop(&mut self) {
        let _ = self.context.wait_idle();
        let device = &self.context.device.raw;
        // SAFETY: The graphics/present queue is quiescent. A cancelled acquisition may
        // never have reached that queue, so wait for the WSI fence before destroying it.
        unsafe {
            if self.state.get_mut().unwrap().acquire_pending {
                let _ = device.wait_for_fences(&[self.acquire_fence], true, u64::MAX);
            }
            device.destroy_fence(self.acquire_fence, None);
            for slot in &self.slots {
                device.destroy_image_view(slot.view, None);
                device.destroy_semaphore(slot.render, None);
            }
            device.destroy_semaphore(self.acquire, None);
            self.api.destroy_swapchain(self.raw, None);
        }
    }
}

/// One acquired native image. Dropping it before presentation retires the swapchain
/// so a later configure can release the unpresented image and its synchronization.
pub struct AcquiredImage {
    release: PresentReleaseToken,
    suboptimal: bool,
    submitted: bool,
}

/// App-side ownership of a swapchain image until WSI accepts it or retires the chain.
struct PresentReleaseToken {
    swapchain: Arc<Swapchain>,
    index: usize,
    handed_back: bool,
}

impl AcquiredImage {
    pub(crate) fn is_transparent(&self) -> bool {
        self.release.swapchain.transparent
    }

    pub fn suboptimal(&self) -> bool {
        self.suboptimal
    }

    pub(crate) fn belongs_to(&self, surface: &Surface) -> bool {
        surface.current.lock().expect("swapchain lock").as_ref().is_some_and(|current| Arc::ptr_eq(current, &self.release.swapchain))
    }

    pub(crate) fn context(&self) -> &Arc<GpuContext> {
        &self.release.swapchain.context
    }

    pub(crate) fn target(&self) -> (vk::Image, vk::ImageView, vk::Extent2D, vk::Format) {
        let slot = &self.release.swapchain.slots[self.release.index];
        (slot.image, slot.view, self.release.swapchain.extent, self.release.swapchain.format)
    }

    pub(crate) fn sync(&self) -> Result<(vk::Semaphore, vk::Semaphore), VulkanError> {
        if self.submitted {
            return Err(VulkanError::Invalid("the Vulkan drawable is already submitted"));
        }
        Ok((self.release.swapchain.acquire, self.release.swapchain.slots[self.release.index].render))
    }

    pub(crate) fn submitted(&mut self, submission: Submission) {
        self.release.swapchain.state.lock().unwrap().submission = Some(submission);
        self.submitted = true;
    }

    pub fn present(mut self) -> Result<bool, VulkanError> {
        if !self.submitted {
            return Err(VulkanError::Invalid("the Vulkan drawable must be rendered before presentation"));
        }
        let swapchain = &self.release.swapchain;
        let slot = &swapchain.slots[self.release.index];
        let waits = [slot.render];
        let swapchains = [swapchain.raw];
        let indices = [self.release.index as u32];
        let info = vk::PresentInfoKHR::default().wait_semaphores(&waits).swapchains(&swapchains).image_indices(&indices);
        let queue = swapchain.context.queue_lock.lock().unwrap();
        // SAFETY: The queue is exclusively locked, and the draw signals the wait semaphore.
        let result = unsafe { swapchain.api.queue_present(swapchain.context.queue, &info) };
        drop(queue);
        let mut state = swapchain.state.lock().unwrap();
        state.acquired = false;
        state.invalidated |= !matches!(result, Ok(false));
        self.release.handed_back = true;
        result.map_err(Into::into)
    }
}

impl Drop for PresentReleaseToken {
    fn drop(&mut self) {
        if !self.handed_back {
            let mut state = self.swapchain.state.lock().unwrap();
            state.acquired = false;
            state.invalidated = true;
        }
    }
}

unsafe fn create_surface(probe: &Probe, display: RawDisplayHandle, window: RawWindowHandle) -> Result<vk::SurfaceKHR, VulkanError> {
    let entry = probe.entry();
    let instance = probe.instance();
    // SAFETY: The caller guarantees that the matching platform handles stay alive.
    let surface = unsafe {
        match (display, window) {
            #[cfg(target_os = "linux")]
            (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(window)) => khr::wayland_surface::Instance::new(entry, instance)
                .create_wayland_surface(
                    &vk::WaylandSurfaceCreateInfoKHR::default()
                        .display(display.display.as_ptr().cast())
                        .surface(window.surface.as_ptr().cast()),
                    None,
                ),
            #[cfg(target_os = "linux")]
            (RawDisplayHandle::Xlib(display), RawWindowHandle::Xlib(window)) => {
                let display = display.display.ok_or(VulkanError::Invalid("the Xlib display handle is absent"))?;
                khr::xlib_surface::Instance::new(entry, instance)
                    .create_xlib_surface(&vk::XlibSurfaceCreateInfoKHR::default().dpy(display.as_ptr().cast()).window(window.window), None)
            }
            #[cfg(target_os = "linux")]
            (RawDisplayHandle::Xcb(display), RawWindowHandle::Xcb(window)) => {
                let connection = display.connection.ok_or(VulkanError::Invalid("the XCB connection handle is absent"))?;
                khr::xcb_surface::Instance::new(entry, instance).create_xcb_surface(
                    &vk::XcbSurfaceCreateInfoKHR::default().connection(connection.as_ptr().cast()).window(window.window.get()),
                    None,
                )
            }
            #[cfg(target_os = "windows")]
            (RawDisplayHandle::Windows(_), RawWindowHandle::Win32(window)) => {
                let instance_handle = window.hinstance.ok_or(VulkanError::Invalid("the Win32 instance handle is absent"))?;
                khr::win32_surface::Instance::new(entry, instance).create_win32_surface(
                    &vk::Win32SurfaceCreateInfoKHR::default().hwnd(window.hwnd.get()).hinstance(instance_handle.get()),
                    None,
                )
            }
            #[cfg(target_os = "android")]
            (RawDisplayHandle::Android(_), RawWindowHandle::AndroidNdk(window)) => khr::android_surface::Instance::new(entry, instance)
                .create_android_surface(&vk::AndroidSurfaceCreateInfoKHR::default().window(window.a_native_window.as_ptr().cast()), None),
            _ => return Err(VulkanError::Invalid("these native handles do not identify a Vulkan surface")),
        }
    }?;
    Ok(surface)
}
