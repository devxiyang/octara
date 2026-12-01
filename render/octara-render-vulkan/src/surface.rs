//! Wayland and X11 surfaces and the transfer of acquired swapchain images.

#[path = "surface/swapchain.rs"]
mod swapchain;

use crate::device::{Device, Instance, log_vk};
use ash::{khr, vk};
use octara_render::OutputColor;
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicU64, Ordering},
};

use swapchain::Swapchain;

struct Handle {
    instance: Arc<Instance>,
    functions: khr::surface::Instance,
    raw: vk::SurfaceKHR,
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: Every swapchain using the surface retains its handle.
        unsafe { self.functions.destroy_surface(self.raw, None) };
    }
}

pub struct Surface {
    id: u64,
    handle: Arc<Handle>,
    swapchain: Mutex<Option<Arc<Swapchain>>>,
}

impl Instance {
    /// Creates a swapchain surface on an existing Linux window.
    ///
    /// # Safety
    ///
    /// The display and window must be valid, match one another, and stay alive until all
    /// clones of the surface and its acquired frames have been released.
    pub unsafe fn create_surface(self: &Arc<Self>, display: RawDisplayHandle, window: RawWindowHandle) -> Result<Arc<Surface>, String> {
        if !self.has_extension(khr::surface::NAME) {
            return Err("Vulkan window surfaces are unavailable".into());
        }
        let raw = match (display, window) {
            (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(window)) if self.has_extension(khr::wayland_surface::NAME) => {
                let functions = khr::wayland_surface::Instance::new(self.entry(), self.raw());
                let info = vk::WaylandSurfaceCreateInfoKHR::default()
                    .display(display.display.as_ptr().cast())
                    .surface(window.surface.as_ptr().cast());
                // SAFETY: The caller supplied a live, matching Wayland display and surface.
                log_vk("create Wayland surface", unsafe { functions.create_wayland_surface(&info, None) })?
            }
            (RawDisplayHandle::Xcb(display), RawWindowHandle::Xcb(window)) if self.has_extension(khr::xcb_surface::NAME) => {
                let functions = khr::xcb_surface::Instance::new(self.entry(), self.raw());
                let connection = display.connection.ok_or("The XCB display has no connection")?;
                let info = vk::XcbSurfaceCreateInfoKHR::default().connection(connection.as_ptr().cast()).window(window.window.get());
                // SAFETY: The caller supplied a live XCB connection and window.
                log_vk("create XCB surface", unsafe { functions.create_xcb_surface(&info, None) })?
            }
            (RawDisplayHandle::Xlib(display), RawWindowHandle::Xlib(window)) if self.has_extension(khr::xlib_surface::NAME) => {
                let functions = khr::xlib_surface::Instance::new(self.entry(), self.raw());
                let display = display.display.ok_or("The Xlib display has no connection")?;
                let info = vk::XlibSurfaceCreateInfoKHR::default().dpy(display.as_ptr().cast()).window(window.window);
                // SAFETY: The caller supplied a live Xlib display and window.
                log_vk("create Xlib surface", unsafe { functions.create_xlib_surface(&info, None) })?
            }
            _ => return Err("The window handles require an available Vulkan Wayland, XCB, or Xlib surface".into()),
        };
        let functions = khr::surface::Instance::new(self.entry(), self.raw());
        let handle = Arc::new(Handle { instance: self.clone(), functions, raw });
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id =
            NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1)).map_err(|_| "Vulkan surface IDs exhausted")?;
        Ok(Arc::new(Surface { id, handle, swapchain: Mutex::new(None) }))
    }
}

impl Surface {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn instance(&self) -> &Arc<Instance> {
        &self.handle.instance
    }

    pub(crate) fn supports(&self, device: vk::PhysicalDevice, family: u32) -> Result<bool, String> {
        // SAFETY: The caller selected a physical device and queue family from this surface's instance.
        log_vk("query surface presentation support", unsafe {
            self.handle.functions.get_physical_device_surface_support(device, family, self.handle.raw)
        })
    }

    pub fn configure(self: &Arc<Self>, device: &Arc<Device>, size: [u32; 2], transparent: bool) -> Result<OutputColor, String> {
        if !Arc::ptr_eq(device.instance_arc(), self.instance()) || !self.supports(device.physical(), device.queue_family())? {
            return Err("The Vulkan device cannot present on this surface".into());
        }
        let mut configured = self.swapchain.lock().expect("Vulkan surface state");
        let previous = configured.take();
        if size.contains(&0) {
            return Ok(previous.as_ref().map_or(OutputColor::SrgbOpaque, |chain| chain.color));
        }
        let previous = match previous {
            Some(previous) if Arc::ptr_eq(device, &previous.device) => Some(previous),
            Some(previous) => {
                if Arc::strong_count(&previous) > 1 {
                    *configured = Some(previous);
                    return Err("The previous Vulkan device still owns an acquired image".into());
                }
                drop(previous);
                None
            }
            None => None,
        };
        // Keeping the old state locked serializes WSI operations while Vulkan retires that swapchain.
        let old = previous.as_ref().map(|chain| {
            let mut state = chain.state.lock().expect("Vulkan swapchain state");
            state.stale = true;
            (chain.raw, state)
        });
        let next = Swapchain::new(
            device.clone(),
            self.handle.clone(),
            size,
            transparent,
            old.as_ref().map_or(vk::SwapchainKHR::null(), |(raw, _)| *raw),
        )?;
        let color = next.color;
        *configured = Some(Arc::new(next));
        Ok(color)
    }

    pub fn acquire(self: &Arc<Self>) -> Acquire {
        let configured = self.swapchain.lock().expect("Vulkan surface state");
        let Some(chain) = configured.as_ref() else { return Acquire::Suspended };
        chain.acquire(self)
    }

    /// Last hardware presentation timestamp, in the timestamp domain of VK_GOOGLE_display_timing.
    pub fn presentation_time_ns(&self) -> Result<Option<u64>, String> {
        let configured = self.swapchain.lock().expect("Vulkan surface state");
        let Some(chain) = configured.as_ref() else { return Ok(None) };
        chain.presentation_time_ns()
    }
}

pub enum Acquire {
    Ready(Acquired),
    Retry,
    Reconfigure,
    Lost,
    Suspended,
}

pub struct Acquired {
    surface: Arc<Surface>,
    chain: Arc<Swapchain>,
    image_index: u32,
    fence_slot: usize,
    ready: OnceLock<Result<(), String>>,
    suboptimal: bool,
    submitted: bool,
    presented: bool,
}

impl Acquired {
    pub fn image(&self) -> vk::Image {
        self.chain.images[self.image_index as usize].image
    }

    pub fn view(&self) -> vk::ImageView {
        self.chain.images[self.image_index as usize].view
    }

    pub fn format(&self) -> vk::Format {
        self.chain.format
    }

    pub fn color(&self) -> OutputColor {
        self.chain.color
    }

    pub fn extent(&self) -> [u32; 2] {
        [self.chain.extent.width, self.chain.extent.height]
    }

    pub fn usage(&self) -> vk::ImageUsageFlags {
        self.chain.usage
    }

    pub fn surface_id(&self) -> u64 {
        self.surface.id()
    }

    pub fn surface(&self) -> &Arc<Surface> {
        &self.surface
    }

    pub fn device(&self) -> &Arc<Device> {
        &self.chain.device
    }

    pub fn suboptimal(&self) -> bool {
        self.suboptimal
    }

    /// Wait for WSI to make the acquired image available and release its acquire fence slot.
    pub fn wait_ready(&self) -> Result<(), String> {
        self.ready
            .get_or_init(|| {
                let fence = self.chain.fences[self.fence_slot];
                let device = &self.chain.device;
                // SAFETY: This owns the fence slot until this wait and cannot race a reset.
                let result = device.check("wait for swapchain image", unsafe { device.raw().wait_for_fences(&[fence], true, u64::MAX) });
                let mut state = self.chain.state.lock().expect("Vulkan swapchain state");
                state.fences_held[self.fence_slot] = false;
                state.stale |= result.is_err();
                result
            })
            .clone()
    }

    /// Binary semaphore to signal when rendering the acquired image is complete.
    pub fn signal_semaphore(&self) -> vk::Semaphore {
        self.chain.images[self.image_index as usize].rendered
    }

    /// Marks that the graphics queue accepted a submission signaling the presentation semaphore.
    ///
    /// # Safety
    ///
    /// The image must be ready and a valid queue submission must have transitioned it
    /// to the presentation layout and signaled its binary semaphore.
    pub unsafe fn mark_submitted(&mut self) {
        self.submitted = true;
    }

    /// Returns whether WSI accepted this image. An out-of-date swapchain requires reconfiguration.
    pub fn present(mut self) -> Result<bool, String> {
        if !self.submitted {
            return Err("The Vulkan drawable has no render submission".into());
        }
        self.presented = self.chain.present(self.image_index)?;
        Ok(self.presented)
    }
}

impl Drop for Acquired {
    fn drop(&mut self) {
        let mut state = self.chain.state.lock().expect("Vulkan swapchain state");
        state.checked_out -= 1;
        // An abandoned image cannot be returned to WSI on the core swapchain API.
        // Retire the generation on the next configure. It still owns any pending acquire fence.
        state.stale |= !self.presented;
    }
}
