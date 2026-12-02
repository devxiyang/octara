use crate::{GpuContext, Probe, Submission, VulkanError, memory::image_view};
use ash::{khr, vk};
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
        let api = khr::surface::Instance::load(probe.entry(), probe.instance());
        Ok(Self { native: Arc::new(NativeSurface { probe, api, raw }), current: Arc::default() })
    }

    pub(crate) fn probe(&self) -> &Arc<Probe> {
        &self.native.probe
    }

    pub(crate) fn supports(&self, physical: vk::PhysicalDevice, queue: u32) -> bool {
        // SAFETY: The queried physical device and surface belong to the shared instance.
        unsafe { self.native.api.get_physical_device_surface_support(physical, queue, self.native.raw) }.unwrap_or(false)
    }

    pub fn configure(&self, context: &Arc<GpuContext>, size: [u32; 2], transparent: bool) -> Result<OutputColor, VulkanError> {
        if size.contains(&0) {
            return Err(VulkanError::OutOfDate);
        }
        if !Arc::ptr_eq(self.probe(), &context.device.probe)
            || !self.supports(context.device.adapter.physical_device, context.device.adapter.queue_family)
        {
            return Err(VulkanError::Invalid("the device queue cannot present this Vulkan surface"));
        }
        let mut current = self.current.lock().unwrap();
        let swapchain = Swapchain::new(context.clone(), self.native.clone(), current.as_deref(), size, transparent)?;
        *current = Some(Arc::new(swapchain));
        Ok(if transparent { OutputColor::SrgbPremultiplied } else { OutputColor::SrgbOpaque })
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
        // SAFETY: The acquire semaphore has no pending signal or wait after the preceding timeline value retired.
        let (index, suboptimal) = match unsafe { swapchain.api.acquire_next_image(swapchain.raw, 0, swapchain.acquire, vk::Fence::null()) }
        {
            Ok(image) => image,
            Err(vk::Result::NOT_READY | vk::Result::TIMEOUT) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        state.acquired = true;
        Ok(Some(AcquiredImage { swapchain: swapchain.clone(), index: index as usize, suboptimal, consumed: false, submitted: false }))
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
    invalidated: bool,
}

struct Swapchain {
    context: Arc<GpuContext>,
    _surface: Arc<NativeSurface>,
    api: khr::swapchain::Device,
    raw: vk::SwapchainKHR,
    extent: vk::Extent2D,
    format: vk::Format,
    acquire: vk::Semaphore,
    slots: Vec<Slot>,
    state: Mutex<SwapchainState>,
}

impl Swapchain {
    fn new(
        context: Arc<GpuContext>,
        surface: Arc<NativeSurface>,
        previous: Option<&Self>,
        size: [u32; 2],
        transparent: bool,
    ) -> Result<Self, VulkanError> {
        let physical = context.device.adapter.physical_device;
        // SAFETY: The physical device and surface belong to the same live instance.
        let caps = unsafe { surface.api.get_physical_device_surface_capabilities(physical, surface.raw) }?;
        let formats = unsafe { surface.api.get_physical_device_surface_formats(physical, surface.raw) }?;
        let preference = [vk::Format::B8G8R8A8_SRGB, vk::Format::R8G8B8A8_SRGB];
        let format = preference
            .into_iter()
            .find_map(|format| {
                formats
                    .iter()
                    .copied()
                    .find(|candidate| {
                        (candidate.format == format || candidate.format == vk::Format::UNDEFINED)
                            && candidate.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR
                    })
                    .map(|candidate| candidate.format(format))
            })
            .ok_or(VulkanError::Invalid("the Vulkan surface has no compatible sRGB color format"))?;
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
        let api = khr::swapchain::Device::load(context.device.probe.instance(), &context.device.raw);
        // SAFETY: Creation parameters are supported by the surface and the context enabled this extension.
        let raw = unsafe { api.create_swapchain(&info, None) }?;
        let mut result = Self {
            context,
            _surface: surface,
            api,
            raw,
            extent,
            format: format.format,
            acquire: vk::Semaphore::null(),
            slots: Vec::new(),
            state: Mutex::default(),
        };
        let device = &result.context.device;
        let semaphore = vk::SemaphoreCreateInfo::default();
        // SAFETY: Swapchain and device live throughout initialization. The guard owns all partial resources.
        result.acquire = unsafe { device.raw.create_semaphore(&semaphore, None) }?;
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
        // SAFETY: The graphics/present queue is quiescent before swapchain resources are destroyed.
        unsafe {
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
    swapchain: Arc<Swapchain>,
    index: usize,
    suboptimal: bool,
    consumed: bool,
    submitted: bool,
}

impl AcquiredImage {
    pub fn suboptimal(&self) -> bool {
        self.suboptimal
    }

    pub(crate) fn belongs_to(&self, surface: &Surface) -> bool {
        surface.current.lock().expect("swapchain lock").as_ref().is_some_and(|current| Arc::ptr_eq(current, &self.swapchain))
    }

    pub(crate) fn context(&self) -> &Arc<GpuContext> {
        &self.swapchain.context
    }

    pub(crate) fn target(&self) -> (vk::Image, vk::ImageView, vk::Extent2D, vk::Format) {
        let slot = &self.swapchain.slots[self.index];
        (slot.image, slot.view, self.swapchain.extent, self.swapchain.format)
    }

    pub(crate) fn sync(&self) -> Result<(vk::Semaphore, vk::Semaphore), VulkanError> {
        if self.submitted {
            return Err(VulkanError::Invalid("the Vulkan drawable is already submitted"));
        }
        Ok((self.swapchain.acquire, self.swapchain.slots[self.index].render))
    }

    pub(crate) fn submitted(&mut self, submission: Submission) {
        self.swapchain.state.lock().unwrap().submission = Some(submission);
        self.submitted = true;
    }

    pub fn present(mut self) -> Result<(), VulkanError> {
        if !self.submitted {
            return Err(VulkanError::Invalid("the Vulkan drawable must be rendered before presentation"));
        }
        let swapchain = &self.swapchain;
        let slot = &swapchain.slots[self.index];
        let waits = [slot.render];
        let swapchains = [swapchain.raw];
        let indices = [self.index as u32];
        let info = vk::PresentInfoKHR::default().wait_semaphores(&waits).swapchains(&swapchains).image_indices(&indices);
        let queue = swapchain.context.queue_lock.lock().unwrap();
        // SAFETY: The queue is exclusively locked, and the draw signals the wait semaphore.
        let result = unsafe { swapchain.api.queue_present(swapchain.context.queue, &info) };
        drop(queue);
        let mut state = swapchain.state.lock().unwrap();
        state.acquired = false;
        state.invalidated |= !matches!(result, Ok(false));
        self.consumed = true;
        match result {
            Ok(false) => Ok(()),
            Ok(true) => Err(VulkanError::OutOfDate),
            Err(error) => Err(error.into()),
        }
    }
}

impl Drop for AcquiredImage {
    fn drop(&mut self) {
        if !self.consumed {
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
            (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(window)) => khr::wayland_surface::Instance::load(entry, instance)
                .create_wayland_surface(
                    &vk::WaylandSurfaceCreateInfoKHR::default()
                        .display(display.display.as_ptr().cast())
                        .surface(window.surface.as_ptr().cast()),
                    None,
                ),
            #[cfg(target_os = "linux")]
            (RawDisplayHandle::Xlib(display), RawWindowHandle::Xlib(window)) => {
                let display = display.display.ok_or(VulkanError::Invalid("the Xlib display handle is absent"))?;
                khr::xlib_surface::Instance::load(entry, instance)
                    .create_xlib_surface(&vk::XlibSurfaceCreateInfoKHR::default().dpy(display.as_ptr().cast()).window(window.window), None)
            }
            #[cfg(target_os = "linux")]
            (RawDisplayHandle::Xcb(display), RawWindowHandle::Xcb(window)) => {
                let connection = display.connection.ok_or(VulkanError::Invalid("the XCB connection handle is absent"))?;
                khr::xcb_surface::Instance::load(entry, instance).create_xcb_surface(
                    &vk::XcbSurfaceCreateInfoKHR::default().connection(connection.as_ptr().cast()).window(window.window.get()),
                    None,
                )
            }
            #[cfg(target_os = "windows")]
            (RawDisplayHandle::Windows(_), RawWindowHandle::Win32(window)) => {
                let instance_handle = window.hinstance.ok_or(VulkanError::Invalid("the Win32 instance handle is absent"))?;
                khr::win32_surface::Instance::load(entry, instance).create_win32_surface(
                    &vk::Win32SurfaceCreateInfoKHR::default().hwnd(window.hwnd.get()).hinstance(instance_handle.get()),
                    None,
                )
            }
            #[cfg(target_os = "android")]
            (RawDisplayHandle::Android(_), RawWindowHandle::AndroidNdk(window)) => khr::android_surface::Instance::load(entry, instance)
                .create_android_surface(&vk::AndroidSurfaceCreateInfoKHR::default().window(window.a_native_window.as_ptr().cast()), None),
            _ => return Err(VulkanError::Invalid("these native handles do not identify a Vulkan surface")),
        }
    }?;
    Ok(surface)
}
