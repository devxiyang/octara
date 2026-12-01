//! Direct Vulkan surfaces and their GPU command worker.

mod worker;

use crate::{
    BackendCapabilities, DeviceGeneration, DeviceOptions, DrawableAcquisition, DrawablePresent, DrawableTarget, GpuBackend, SurfaceSession,
};
use octara_render::OutputColor;
use octara_render_vulkan::{Acquire, Acquired, Device, Instance, Surface};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};

pub use worker::{VulkanGpuDevice, VulkanSurfaceLease};

#[derive(Default)]
pub struct VulkanBackend {
    instance: Mutex<Option<Arc<Instance>>>,
}

impl VulkanBackend {
    fn instance(&self) -> Result<Arc<Instance>, String> {
        let mut cached = self.instance.lock().expect("Vulkan backend instance");
        if let Some(instance) = cached.as_ref() {
            return Ok(instance.clone());
        }
        let instance = Instance::new()?;
        *cached = Some(instance.clone());
        Ok(instance)
    }
}

impl GpuBackend for VulkanBackend {
    type Device = VulkanGpuDevice;
    type Surface = VulkanSurfaceSession;
    type RendererFactory = Infallible;

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities::default()
    }

    unsafe fn create_surface(&self, display: RawDisplayHandle, window: RawWindowHandle) -> Result<VulkanSurfaceSession, String> {
        let instance = self.instance()?;
        // SAFETY: The host keeps the display and window valid for the session and its drawables.
        let raw = unsafe { instance.create_surface(display, window)? };
        Ok(VulkanSurfaceSession { raw, active: Arc::default() })
    }

    fn create_device(
        &self,
        compatible_surface: &VulkanSurfaceSession,
        generation: Arc<DeviceGeneration>,
        profile: bool,
        _surface_renderer: Option<&Infallible>,
        thread_setup: fn(),
    ) -> Result<VulkanGpuDevice, String> {
        self.create_device_with_options(compatible_surface, generation, None, DeviceOptions::new(profile, thread_setup))
    }

    fn create_device_with_options(
        &self,
        compatible_surface: &VulkanSurfaceSession,
        generation: Arc<DeviceGeneration>,
        _surface_renderer: Option<&Infallible>,
        options: DeviceOptions,
    ) -> Result<VulkanGpuDevice, String> {
        let device = Device::new(self.instance()?, Some(&compatible_surface.raw))?;
        VulkanGpuDevice::spawn(device, generation, options)
    }
}

struct SurfaceDevice {
    raw: Arc<Device>,
    generation: Arc<DeviceGeneration>,
}

impl SurfaceDevice {
    fn report_loss(&self) {
        if self.raw.is_lost() {
            self.generation.mark_vulkan_lost();
        }
    }
}

#[derive(Clone)]
pub struct VulkanSurfaceSession {
    raw: Arc<Surface>,
    active: Arc<Mutex<Option<Arc<SurfaceDevice>>>>,
}

impl SurfaceSession for VulkanSurfaceSession {
    type Device = VulkanGpuDevice;

    fn configure(
        &self,
        device: &VulkanGpuDevice,
        lease: &VulkanSurfaceLease,
        size: [u32; 2],
        transparent: bool,
    ) -> Result<OutputColor, String> {
        if !device.owns_surface_lease(lease) {
            return Err("the surface lease belongs to a different Vulkan device".into());
        }
        let active = SurfaceDevice { raw: device.device.clone(), generation: device.generation.clone() };
        let mut current = self.active.lock().expect("Vulkan surface device");
        let color = self.raw.configure(&active.raw, size, transparent).inspect_err(|_| active.report_loss())?;
        *current = Some(Arc::new(active));
        Ok(color)
    }

    fn acquire(&self, _color: OutputColor) -> DrawableAcquisition<VulkanDrawableTarget> {
        let Some(device) = self.active.lock().expect("Vulkan surface device").clone() else {
            return DrawableAcquisition::Reconfigure;
        };
        match self.raw.acquire() {
            Acquire::Ready(acquired) => DrawableAcquisition::Ready(Box::new(VulkanDrawableTarget { acquired, device })),
            Acquire::Retry => DrawableAcquisition::Retry,
            Acquire::Reconfigure => DrawableAcquisition::Reconfigure,
            Acquire::Lost => {
                device.report_loss();
                DrawableAcquisition::Lost
            }
            Acquire::Suspended => DrawableAcquisition::Suspended,
        }
    }
}

pub struct VulkanDrawableTarget {
    acquired: Acquired,
    device: Arc<SurfaceDevice>,
}

impl DrawableTarget for VulkanDrawableTarget {
    fn present(self: Box<Self>) -> Result<DrawablePresent, String> {
        let Self { acquired, device } = *self;
        let presented = acquired.present().inspect_err(|_| device.report_loss())?;
        Ok(if presented { DrawablePresent::Presented } else { DrawablePresent::Reconfigure })
    }

    fn suboptimal(&self) -> bool {
        self.acquired.suboptimal()
    }
}
