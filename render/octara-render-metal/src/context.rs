//! Immutable pipeline states and device-global assets.

use crate::{
    MetalError,
    direct::Pipelines,
    submit::{Queue, SubmitBackend},
    target::Device,
};
use objc2::rc::Retained;
use objc2_foundation::NSProcessInfo;
use objc2_metal::*;
use octara_render::frame::assets::DeviceAssets;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};

/// Shared pipeline states, command queue, and asset storage for one Apple GPU.
pub struct GpuContext {
    device: Retained<Device>,
    pub(crate) queue: Queue,
    frame: Mutex<Option<Arc<Pipelines>>>,
    frame_assets: Mutex<Option<DeviceAssets>>,
    pub(crate) frame_submissions: Mutex<u64>,
}

type ContextKey = (u64, SubmitBackend);
static DEVICES: Mutex<Option<HashMap<ContextKey, Weak<GpuContext>>>> = Mutex::new(None);

impl GpuContext {
    /// Uses the default Apple GPU with the preferred Metal submission API.
    pub fn system_default_frame() -> Result<Arc<Self>, MetalError> {
        Self::system_default_frame_with_backend(SubmitBackend::preferred())
    }

    pub fn system_default_frame_with_backend(backend: SubmitBackend) -> Result<Arc<Self>, MetalError> {
        let device = MTLCreateSystemDefaultDevice().ok_or_else(|| MetalError::unsupported("No Metal device was found"))?;
        Self::shared_context(device, backend, None)
    }

    pub fn renew_default_frame(self: &Arc<Self>) -> Result<Arc<Self>, MetalError> {
        let device = MTLCreateSystemDefaultDevice().ok_or_else(|| MetalError::unsupported("No Metal device was found"))?;
        Self::shared_context(device, self.submit_backend(), Some(self))
    }

    fn shared_context(device: Retained<Device>, backend: SubmitBackend, retired: Option<&Arc<Self>>) -> Result<Arc<Self>, MetalError> {
        validate_device(&device)?;
        if backend == SubmitBackend::Metal4 && !SubmitBackend::metal4_available() {
            return Err(MetalError::unsupported("Metal 4 requires macOS 26 or iOS 26"));
        }
        let id = (device.registryID(), backend);
        let mut devices = DEVICES.lock().expect("Metal device registry");
        let devices = devices.get_or_insert_with(HashMap::new);
        if let Some(context) = devices.get(&id).and_then(Weak::upgrade)
            && retired.is_none_or(|retired| !Arc::ptr_eq(retired, &context))
        {
            return Ok(context);
        }
        let queue = Queue::new(&device, backend)?;
        let context =
            Arc::new(Self { device, queue, frame: Mutex::new(None), frame_assets: Mutex::default(), frame_submissions: Mutex::new(0) });
        devices.retain(|_, old| old.strong_count() != 0);
        devices.insert(id, Arc::downgrade(&context));
        Ok(context)
    }

    pub fn device(&self) -> &Device {
        &self.device
    }

    pub(crate) fn owned_device(&self) -> Retained<Device> {
        self.device.clone()
    }

    pub fn submit_backend(&self) -> SubmitBackend {
        self.queue.backend()
    }

    /// Identifies this context's frame submission queue.
    pub fn submit_queue_id(&self) -> usize {
        self.queue.identity()
    }

    pub(crate) fn drain_queue(&self) -> Result<(), MetalError> {
        self.queue.drain()
    }

    /// Applies memory pressure to atlas policy and retired frame allocations.
    pub fn set_glyph_memory_pressure(&self, pressure: octara_core::model::memory::MemoryPressure) {
        let policy = self.frame_assets.lock().expect("Metal frame assets").clone();
        if let Some(assets) = &policy {
            assets.set_memory_pressure(pressure);
        }
        if let Some(pipelines) = self.frame.lock().expect("Metal frame pipelines").as_ref() {
            pipelines.set_pressure(pressure != octara_core::model::memory::MemoryPressure::Normal, policy.as_ref());
        }
    }

    /// Actual bytes allocated for resident glyph-coverage pages on this device.
    pub fn glyph_atlas_bytes(&self) -> usize {
        self.frame.lock().expect("Metal frame pipelines").as_ref().map_or(0, |pipelines| pipelines.atlas_bytes())
    }

    /// CPU reservations shared by all direct frame sessions for this queue generation.
    pub fn frame_assets(&self, generation: u64) -> DeviceAssets {
        let mut slot = self.frame_assets.lock().expect("Metal frame assets");
        let assets = slot.get_or_insert_with(|| DeviceAssets::new(generation, 16));
        assets.replace_device(generation);
        assets.clone()
    }

    pub(crate) fn frame_asset_policy(&self) -> Option<DeviceAssets> {
        self.frame_assets.lock().expect("Metal frame assets").clone()
    }

    pub(crate) fn frame_pipelines(&self) -> Result<Arc<Pipelines>, MetalError> {
        let mut frame = self.frame.lock().expect("Metal frame pipelines");
        if let Some(pipelines) = &*frame {
            return Ok(pipelines.clone());
        }
        let pipelines = Arc::new(Pipelines::new(&self.device, self.queue.clone())?);
        *frame = Some(pipelines.clone());
        Ok(pipelines)
    }
}

fn validate_device(device: &Device) -> Result<(), MetalError> {
    let os = NSProcessInfo::processInfo().operatingSystemVersion();
    #[cfg(target_os = "macos")]
    let (required, floor) = ((15, 4), "macOS 15.4");
    #[cfg(target_os = "ios")]
    let (required, floor) = ((18, 4), "iOS 18.4");
    if (os.majorVersion, os.minorVersion) < required {
        return Err(MetalError::unsupported(format!("Metal 3.2 requires {floor} or later")));
    }
    if !device.supportsFamily(MTLGPUFamily::Apple7) || !device.hasUnifiedMemory() {
        return Err(MetalError::unsupported(format!("Apple7 or newer unified-memory hardware is required. Found {}", device.name())));
    }
    Ok(())
}
