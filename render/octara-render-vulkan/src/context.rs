use crate::{Adapter, Probe, VulkanError, assets::Assets, glyphs::GlyphAssets, pipelines::Pipelines, surface::Surface};
use ash::{ext, khr, vk};
use octara_render::capabilities::UnsupportedGpuHardware;
use std::sync::{
    Arc, Mutex, OnceLock, Weak,
    atomic::{AtomicU64, Ordering},
};

pub(crate) struct Device {
    pub(crate) raw: ash::Device,
    pub(crate) probe: Arc<Probe>,
    pub(crate) adapter: Adapter,
    pub(crate) limits: vk::PhysicalDeviceLimits,
    pub(crate) mesh_shader: Option<ext::mesh_shader::Device>,
    pub(crate) task_shader: bool,
    memory: vk::PhysicalDeviceMemoryProperties,
    #[cfg(target_os = "linux")]
    pub(crate) dma_buf: bool,
    #[cfg(target_os = "linux")]
    pub(crate) drm_modifiers: bool,
}

impl Device {
    pub(crate) fn memory_type(&self, allowed: u32, required: vk::MemoryPropertyFlags) -> Result<u32, VulkanError> {
        (0..self.memory.memory_type_count)
            .find(|&index| allowed & (1 << index) != 0 && self.memory.memory_types[index as usize].property_flags.contains(required))
            .ok_or(VulkanError::Invalid("Vulkan has no compatible memory type for the GPU allocation"))
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: All resources hold this device and have already been destroyed.
        unsafe { self.raw.destroy_device(None) };
    }
}

pub struct GpuContext {
    pub(crate) device: Arc<Device>,
    pub(crate) pipelines: Pipelines,
    pub(crate) extensions: crate::extensions::Registry,
    pub(crate) assets: Mutex<Assets>,
    pub(crate) glyph_assets: Mutex<GlyphAssets>,
    pub(crate) glyph_generation: AtomicU64,
    pub(crate) backdrop: crate::window::backdrop::BackdropPipelines,
    pub(crate) queue: vk::Queue,
    pub(crate) queue_lock: Mutex<()>,
    timeline: vk::Semaphore,
    submitted: AtomicU64,
    swapchain: bool,
}

impl GpuContext {
    pub fn headless() -> Result<Arc<Self>, VulkanError> {
        let probe = Probe::shared()?;
        let adapter = probe.select_adapter()?;
        Self::shared(probe, adapter, false)
    }

    pub fn for_surface(surface: &Surface) -> Result<Arc<Self>, VulkanError> {
        let probe = surface.probe().clone();
        let adapter = probe.select_adapter_matching(|device, family| surface.supports(device, family))?;
        Self::shared(probe, adapter, true)
    }

    fn shared(probe: Arc<Probe>, adapter: Adapter, needs_swapchain: bool) -> Result<Arc<Self>, VulkanError> {
        static CONTEXTS: OnceLock<Mutex<Vec<Weak<GpuContext>>>> = OnceLock::new();
        let mut contexts = CONTEXTS.get_or_init(Mutex::default).lock().unwrap();
        contexts.retain(|context| context.strong_count() != 0);
        if let Some(context) = contexts.iter().filter_map(Weak::upgrade).find(|context| {
            Arc::ptr_eq(&context.device.probe, &probe)
                && context.device.adapter.physical_device == adapter.physical_device
                && context.device.adapter.queue_family == adapter.queue_family
                && (!needs_swapchain || context.swapchain)
        }) {
            return Ok(context);
        }
        let context = Arc::new(Self::new(probe, adapter, needs_swapchain)?);
        contexts.push(Arc::downgrade(&context));
        Ok(context)
    }

    fn new(probe: Arc<Probe>, adapter: Adapter, needs_swapchain: bool) -> Result<Self, VulkanError> {
        let instance = probe.instance();
        // SAFETY: The adapter was selected on this instance.
        let available = unsafe { instance.enumerate_device_extension_properties(adapter.physical_device) }?;
        let swapchain = available.iter().any(|extension| extension.extension_name_as_c_str() == Ok(khr::swapchain::NAME));
        if needs_swapchain && !swapchain {
            return Err(UnsupportedGpuHardware::new("the Vulkan device has no native swapchain support").0.into());
        }
        let mut extensions = if swapchain { vec![khr::swapchain::NAME.as_ptr()] } else { Vec::new() };
        let mut mesh = crate::extensions::mesh_features(instance, adapter.physical_device, &available);
        let mesh_enabled = mesh.mesh_shader != 0;
        let task_shader = mesh_enabled && mesh.task_shader != 0;
        if mesh_enabled {
            extensions.push(ext::mesh_shader::NAME.as_ptr());
        }
        #[cfg(target_os = "linux")]
        let (extensions, dma_buf, drm_modifiers) = {
            let mut extensions = extensions;
            let advertised = |name| available.iter().any(|extension| extension.extension_name_as_c_str() == Ok(name));
            let imports = [khr::external_memory_fd::NAME, ext::external_memory_dma_buf::NAME, ext::queue_family_foreign::NAME];
            let dma_buf = imports.into_iter().all(advertised);
            let drm_modifiers = dma_buf && advertised(ext::image_drm_format_modifier::NAME);
            if dma_buf {
                extensions.extend(imports.map(std::ffi::CStr::as_ptr));
            }
            if drm_modifiers {
                extensions.push(ext::image_drm_format_modifier::NAME.as_ptr());
            }
            (extensions, dma_buf, drm_modifiers)
        };
        let priorities = [1.0];
        let queues = [vk::DeviceQueueCreateInfo::default().queue_family_index(adapter.queue_family).queue_priorities(&priorities)];
        let mut v12 = vk::PhysicalDeviceVulkan12Features::default()
            .descriptor_indexing(true)
            .runtime_descriptor_array(true)
            .descriptor_binding_partially_bound(true)
            .shader_sampled_image_array_non_uniform_indexing(true)
            .buffer_device_address(true)
            .shader_float16(true)
            .draw_indirect_count(true)
            .timeline_semaphore(true);
        let mut v13 = vk::PhysicalDeviceVulkan13Features::default().dynamic_rendering(true).synchronization2(true).maintenance4(true);
        let mut create = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queues)
            .enabled_extension_names(&extensions)
            .push_next(&mut v12)
            .push_next(&mut v13);
        if mesh_enabled {
            create = create.push_next(&mut mesh);
        }
        // SAFETY: The adapter probe verified every requested core feature and queue.
        let raw = unsafe { instance.create_device(adapter.physical_device, &create, None) }?;
        let memory = unsafe { instance.get_physical_device_memory_properties(adapter.physical_device) };
        let limits = unsafe { instance.get_physical_device_properties(adapter.physical_device) }.limits;
        let queue = unsafe { raw.get_device_queue(adapter.queue_family, 0) };
        let mesh_shader = mesh_enabled.then(|| ext::mesh_shader::Device::new(instance, &raw));
        let device = Arc::new(Device {
            raw,
            mesh_shader,
            task_shader,
            probe,
            adapter,
            limits,
            memory,
            #[cfg(target_os = "linux")]
            dma_buf,
            #[cfg(target_os = "linux")]
            drm_modifiers,
        });
        let pipelines = Pipelines::new(device.clone())?;
        let backdrop = crate::window::backdrop::BackdropPipelines::new(device.clone())?;
        let mut semaphore_type = vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
        let create = vk::SemaphoreCreateInfo::default().push_next(&mut semaphore_type);
        // SAFETY: Timeline semaphores were enabled at device creation.
        let timeline = unsafe { device.raw.create_semaphore(&create, None) }?;
        Ok(Self {
            device,
            pipelines,
            extensions: crate::extensions::Registry::default(),
            assets: Mutex::new(Assets::default()),
            glyph_assets: Mutex::new(GlyphAssets::default()),
            glyph_generation: AtomicU64::new(1),
            backdrop,
            queue,
            queue_lock: Mutex::default(),
            timeline,
            submitted: AtomicU64::new(0),
            swapchain,
        })
    }

    pub(crate) fn submit(
        self: &Arc<Self>,
        command: vk::CommandBuffer,
        presentation: Option<(vk::Semaphore, vk::Semaphore)>,
    ) -> Result<Submission, VulkanError> {
        self.submit_with(command, presentation, |_| Ok(()))
    }

    pub(crate) fn submit_with(
        self: &Arc<Self>,
        command: vk::CommandBuffer,
        presentation: Option<(vk::Semaphore, vk::Semaphore)>,
        prepare: impl FnOnce(u64) -> Result<(), VulkanError>,
    ) -> Result<Submission, VulkanError> {
        let _queue = self.queue_lock.lock().unwrap();
        let value = self.submitted.load(Ordering::Relaxed) + 1;
        prepare(value)?;
        let mut signals = [
            vk::SemaphoreSubmitInfo::default().semaphore(self.timeline).value(value).stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
            vk::SemaphoreSubmitInfo::default(),
        ];
        let mut waits = [vk::SemaphoreSubmitInfo::default()];
        let (wait_count, signal_count) = match presentation {
            Some((acquired, rendered)) => {
                waits[0] =
                    vk::SemaphoreSubmitInfo::default().semaphore(acquired).stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT);
                signals[1] = vk::SemaphoreSubmitInfo::default().semaphore(rendered).stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS);
                (1, 2)
            }
            None => (0, 1),
        };
        let commands = [vk::CommandBufferSubmitInfo::default().command_buffer(command)];
        let info = vk::SubmitInfo2::default()
            .wait_semaphore_infos(&waits[..wait_count])
            .command_buffer_infos(&commands)
            .signal_semaphore_infos(&signals[..signal_count]);
        // SAFETY: Access to the sole queue is locked. The producer keeps command resources live through the epoch.
        unsafe { self.device.raw.queue_submit2(self.queue, &[info], vk::Fence::null()) }?;
        self.submitted.store(value, Ordering::Release);
        Ok(Submission { context: self.clone(), value })
    }

    /// Releases empty shared image allocations after their descriptor leases retire.
    pub fn trim_unused_images(&self) {
        self.assets.lock().expect("Vulkan image assets").trim_unused_images();
    }

    pub fn wait_idle(&self) -> Result<(), VulkanError> {
        let _queue = self.queue_lock.lock().unwrap();
        // SAFETY: The sole queue is locked for the duration of the wait.
        Ok(unsafe { self.device.raw.queue_wait_idle(self.queue) }?)
    }

    pub(crate) fn completed(&self) -> Result<u64, VulkanError> {
        // SAFETY: The device owns the live timeline.
        Ok(unsafe { self.device.raw.get_semaphore_counter_value(self.timeline) }?)
    }
}

impl Drop for GpuContext {
    fn drop(&mut self) {
        let _ = self.wait_idle();
        self.extensions.retire_graphics(&self.device);
        // SAFETY: Queue work has retired before destruction of the context's resources.
        unsafe { self.device.raw.destroy_semaphore(self.timeline, None) };
    }
}

#[derive(Clone)]
pub struct Submission {
    context: Arc<GpuContext>,
    value: u64,
}

impl Submission {
    pub fn is_complete(&self) -> bool {
        self.context.completed().is_ok_and(|completed| completed >= self.value)
    }

    pub fn epoch(&self) -> u64 {
        self.value
    }

    pub fn wait(&self) -> Result<(), VulkanError> {
        let semaphores = [self.context.timeline];
        let values = [self.value];
        let info = vk::SemaphoreWaitInfo::default().semaphores(&semaphores).values(&values);
        // SAFETY: This submission retains the live timeline and its assigned value.
        Ok(unsafe { self.context.device.raw.wait_semaphores(&info, u64::MAX) }?)
    }
}

pub(crate) struct Commands {
    pub(crate) raw: vk::CommandBuffer,
    pool: vk::CommandPool,
    device: Arc<Device>,
}

impl Commands {
    pub(crate) fn new(device: &Arc<Device>) -> Result<Self, VulkanError> {
        let create = vk::CommandPoolCreateInfo::default().queue_family_index(device.adapter.queue_family);
        // SAFETY: The pool uses the device's selected queue family.
        let pool = unsafe { device.raw.create_command_pool(&create, None) }?;
        let mut commands = Self { raw: vk::CommandBuffer::null(), pool, device: device.clone() };
        let allocate = vk::CommandBufferAllocateInfo::default().command_pool(pool).command_buffer_count(1);
        // SAFETY: The pool is alive and has no other owners.
        commands.raw = unsafe { device.raw.allocate_command_buffers(&allocate) }?[0];
        Ok(commands)
    }

    pub(crate) fn begin(&mut self) -> Result<vk::CommandBuffer, VulkanError> {
        let info = vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        // SAFETY: The owner has observed the prior command's completion before resetting the pool.
        unsafe {
            self.device.raw.reset_command_pool(self.pool, vk::CommandPoolResetFlags::empty())?;
            self.device.raw.begin_command_buffer(self.raw, &info)?;
        }
        Ok(self.raw)
    }

    pub(crate) fn end(&mut self) -> Result<(), VulkanError> {
        // SAFETY: The owner finished recording an active command buffer.
        Ok(unsafe { self.device.raw.end_command_buffer(self.raw) }?)
    }
}

impl Drop for Commands {
    fn drop(&mut self) {
        // SAFETY: The owner waits for any submission that uses this pool before dropping.
        unsafe { self.device.raw.destroy_command_pool(self.pool, None) };
    }
}
