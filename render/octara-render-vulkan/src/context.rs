use crate::{
    Adapter, FrameCapabilities, Probe, VulkanError,
    assets::Assets,
    capabilities::{API_VERSION_1_4, Profile},
    dgc,
    frame::PhysicalAssets,
    glyphs::GlyphAssets,
    pipelines::Pipelines,
    surface::Surface,
};
use ash::{ext, khr, vk};
use octara_render::capabilities::UnsupportedGpuHardware;
use octara_render::frame::assets::DeviceAssets;
use std::sync::{
    Arc, Mutex, OnceLock, Weak,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

pub(crate) struct Device {
    pub(crate) raw: ash::Device,
    pub(crate) probe: Arc<Probe>,
    pub(crate) adapter: Adapter,
    pub(crate) limits: vk::PhysicalDeviceLimits,
    device_type: vk::PhysicalDeviceType,
    pub(crate) mesh_shader: Option<ext::mesh_shader::Device>,
    pub(crate) task_shader: bool,
    pub(crate) local_read: bool,
    storage_image_extended_formats: bool,
    pub(crate) generated_commands: Option<dgc::Device>,
    memory: vk::PhysicalDeviceMemoryProperties,
    #[cfg(target_os = "linux")]
    pub(crate) dma_buf: bool,
    #[cfg(target_os = "linux")]
    pub(crate) drm_modifiers: bool,
}

impl Device {
    pub(crate) fn memory_type(&self, allowed: u32, required: vk::MemoryPropertyFlags) -> Result<u32, VulkanError> {
        self.find_memory_type(allowed, required).ok_or(VulkanError::Invalid("Vulkan has no compatible memory type for the GPU allocation"))
    }

    pub(crate) fn find_memory_type(&self, allowed: u32, required: vk::MemoryPropertyFlags) -> Option<u32> {
        (0..self.memory.memory_type_count).find(|&index| allowed & (1 << index) != 0 && self.memory_flags(index).contains(required))
    }

    pub(crate) fn memory_flags(&self, index: u32) -> vk::MemoryPropertyFlags {
        self.memory.memory_types[index as usize].property_flags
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
    paged: Option<PagedPipelines>,
    pub(crate) extensions: crate::extensions::Registry,
    pub(crate) assets: Mutex<Assets>,
    pub(crate) glyph_assets: Mutex<GlyphAssets>,
    pub(crate) glyph_generation: AtomicU64,
    pub(crate) queue: vk::Queue,
    pub(crate) queue_lock: Mutex<()>,
    pub(crate) physical_frames: Mutex<PhysicalAssets>,
    frame_assets: Mutex<Option<DeviceAssets>>,
    timeline: vk::Semaphore,
    submitted: AtomicU64,
    lost: AtomicBool,
    swapchain: bool,
}

pub(crate) struct PagedPipelines {
    pub(crate) pipelines: Pipelines,
    pub(crate) backdrop: crate::window::backdrop::BackdropPipelines,
}

impl GpuContext {
    pub fn headless() -> Result<Arc<Self>, VulkanError> {
        let probe = Probe::shared()?;
        let adapter = probe.select_adapter()?;
        Self::shared(probe, adapter, false, Profile::Paged)
    }

    pub fn for_surface(surface: &Surface) -> Result<Arc<Self>, VulkanError> {
        let probe = surface.probe().clone();
        let adapter = probe.select_adapter_matching(|device, family| surface.supports(device, family))?;
        Self::shared(probe, adapter, true, Profile::Paged)
    }

    /// Creates the Vulkan 1.3 frame device without initializing the paged renderer.
    pub fn headless_frame() -> Result<Arc<Self>, VulkanError> {
        let probe = Probe::shared()?;
        let adapter = probe.select_adapter_for(Profile::Frame, |_, _| true)?;
        Self::shared(probe, adapter, false, Profile::Frame)
    }

    /// Selects a frame device whose graphics queue can present this surface.
    pub fn for_frame_surface(surface: &Surface) -> Result<Arc<Self>, VulkanError> {
        let probe = surface.probe().clone();
        let adapter = probe.select_adapter_for(Profile::Frame, |device, family| surface.supports(device, family))?;
        Self::shared(probe, adapter, true, Profile::Frame)
    }

    pub(crate) fn paged(&self) -> &PagedPipelines {
        self.paged.as_ref().expect("the paged renderer uses its own capability profile")
    }

    pub(crate) fn supports_frames(&self) -> bool {
        self.paged.is_none()
    }

    pub fn frame_capabilities(&self) -> FrameCapabilities {
        FrameCapabilities {
            sampled_images: self.device.adapter.sampled_images,
            compute: self.device.adapter.queue_flags.contains(vk::QueueFlags::COMPUTE),
            local_read: self.device.local_read,
            #[cfg(target_os = "linux")]
            dma_buf: self.device.dma_buf,
            #[cfg(not(target_os = "linux"))]
            dma_buf: false,
            storage_image_extended_formats: self.device.storage_image_extended_formats,
            max_compute_workgroups: self.device.limits.max_compute_work_group_count,
        }
    }

    /// Indicates whether this integrated device can consume coherently mapped frame streams.
    pub fn supports_mapped_frames(&self) -> bool {
        self.supports_frames()
            && matches!(self.device.device_type, vk::PhysicalDeviceType::INTEGRATED_GPU | vk::PhysicalDeviceType::CPU)
            && self.device.find_memory_type(u32::MAX, crate::memory::MAPPED_FRAME_MEMORY).is_some()
    }

    /// Returns the shared assets for windows and captures in this device generation.
    pub fn frame_assets(&self, generation: u64) -> DeviceAssets {
        const MAX_ATLAS_PAGES: u32 = 8;
        let mut state = self.frame_assets.lock().expect("Vulkan frame asset policy");
        let assets =
            state.get_or_insert_with(|| DeviceAssets::new(generation, MAX_ATLAS_PAGES.min(self.device.adapter.sampled_images / 2)));
        assets.replace_device(generation);
        assets.clone()
    }

    pub(crate) fn current_frame_assets(&self) -> Option<DeviceAssets> {
        self.frame_assets.lock().expect("Vulkan frame asset policy").clone()
    }

    fn shared(probe: Arc<Probe>, adapter: Adapter, needs_swapchain: bool, profile: Profile) -> Result<Arc<Self>, VulkanError> {
        static CONTEXTS: OnceLock<Mutex<Vec<Weak<GpuContext>>>> = OnceLock::new();
        let mut contexts = CONTEXTS.get_or_init(Mutex::default).lock().unwrap();
        contexts.retain(|context| context.strong_count() != 0);
        if let Some(context) = contexts.iter().filter_map(Weak::upgrade).find(|context| {
            !context.lost.load(Ordering::Acquire)
                && context.supports_frames() == (profile == Profile::Frame)
                && Arc::ptr_eq(&context.device.probe, &probe)
                && context.device.adapter.physical_device == adapter.physical_device
                && context.device.adapter.queue_family == adapter.queue_family
                && if profile == Profile::Frame { needs_swapchain == context.swapchain } else { !needs_swapchain || context.swapchain }
        }) {
            return Ok(context);
        }
        let context = Arc::new(Self::new(probe, adapter, needs_swapchain, profile)?);
        contexts.push(Arc::downgrade(&context));
        Ok(context)
    }

    pub(crate) fn new(probe: Arc<Probe>, adapter: Adapter, needs_swapchain: bool, profile: Profile) -> Result<Self, VulkanError> {
        let instance = probe.instance();
        // SAFETY: The adapter was selected on this instance.
        let available = unsafe { instance.enumerate_device_extension_properties(adapter.physical_device) }?;
        let advertised = |name| available.iter().any(|extension| extension.extension_name_as_c_str() == Ok(name));
        let supports_swapchain = advertised(khr::swapchain::NAME);
        if needs_swapchain && !supports_swapchain {
            return Err(UnsupportedGpuHardware::new("the Vulkan device has no native swapchain support").0.into());
        }
        let swapchain = supports_swapchain && (needs_swapchain || profile == Profile::Paged);
        let mut extensions = if swapchain { vec![khr::swapchain::NAME.as_ptr()] } else { Vec::new() };
        let mut mesh = if profile == Profile::Paged {
            crate::extensions::mesh_features(instance, adapter.physical_device, &available)
        } else {
            vk::PhysicalDeviceMeshShaderFeaturesEXT::default()
        };
        let mesh_enabled = mesh.mesh_shader != 0;
        let task_shader = mesh_enabled && mesh.task_shader != 0;
        if mesh_enabled {
            extensions.push(ext::mesh_shader::NAME.as_ptr());
        }
        let core_14 = adapter.api_version >= API_VERSION_1_4;
        let can_local_read = core_14 || advertised(khr::dynamic_rendering_local_read::NAME);
        let can_generate = profile == Profile::Paged && advertised(dgc::EXTENSION_NAME) && (core_14 || advertised(khr::maintenance5::NAME));
        let mut local_read_feature = vk::PhysicalDeviceDynamicRenderingLocalReadFeaturesKHR::default();
        let mut generated_feature = dgc::PhysicalDeviceDeviceGeneratedCommandsFeaturesEXT::default();
        let mut maintenance5 = vk::PhysicalDeviceMaintenance5FeaturesKHR::default();
        let mut features = vk::PhysicalDeviceFeatures2::default();
        if can_local_read {
            features = features.push_next(&mut local_read_feature);
        }
        if can_generate {
            features = features.push_next(&mut maintenance5).push_next(&mut generated_feature);
        }
        // SAFETY: Only advertised optional features are in this writable query chain.
        unsafe { instance.get_physical_device_features2(adapter.physical_device, &mut features) };
        let supported_storage_formats = features.features.shader_storage_image_extended_formats != 0;
        local_read_feature.p_next = std::ptr::null_mut();
        maintenance5.p_next = std::ptr::null_mut();
        generated_feature.p_next = std::ptr::null_mut();
        let local_read = local_read_feature.dynamic_rendering_local_read != 0;
        if local_read && !core_14 {
            extensions.push(khr::dynamic_rendering_local_read::NAME.as_ptr());
        }
        let generated_enabled = can_generate
            && generated_feature.device_generated_commands != 0
            && maintenance5.maintenance5 != 0
            && supports_generated_draws(instance, adapter.physical_device);
        if generated_enabled {
            generated_feature.dynamic_generated_pipeline_layout = vk::FALSE;
            extensions.push(dgc::EXTENSION_NAME.as_ptr());
            if !core_14 {
                extensions.push(khr::maintenance5::NAME.as_ptr());
            }
        }
        #[cfg(target_os = "linux")]
        let (extensions, dma_buf, drm_modifiers) = {
            let mut extensions = extensions;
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
        let mut v12 = profile.base_features();
        let mut v13 = profile.rendering_features();
        let storage_image_extended_formats =
            profile == Profile::Frame && adapter.queue_flags.contains(vk::QueueFlags::COMPUTE) && supported_storage_formats;
        let core = vk::PhysicalDeviceFeatures::default().shader_storage_image_extended_formats(storage_image_extended_formats);
        let mut create = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queues)
            .enabled_extension_names(&extensions)
            .enabled_features(&core)
            .push_next(&mut v12)
            .push_next(&mut v13);
        if mesh_enabled {
            create = create.push_next(&mut mesh);
        }
        if local_read {
            create = create.push_next(&mut local_read_feature);
        }
        if generated_enabled {
            create = create.push_next(&mut maintenance5).push_next(&mut generated_feature);
        }
        // SAFETY: The adapter probe verified every requested core feature and queue.
        let raw = unsafe { instance.create_device(adapter.physical_device, &create, None) }?;
        let memory = unsafe { instance.get_physical_device_memory_properties(adapter.physical_device) };
        let properties = unsafe { instance.get_physical_device_properties(adapter.physical_device) };
        let queue = unsafe { raw.get_device_queue(adapter.queue_family, 0) };
        let mesh_shader = mesh_enabled.then(|| ext::mesh_shader::Device::new(instance, &raw));
        let generated_commands = generated_enabled.then(|| dgc::Device::load(instance, &raw)).flatten();
        let device = Arc::new(Device {
            raw,
            mesh_shader,
            task_shader,
            local_read,
            storage_image_extended_formats,
            generated_commands,
            probe,
            adapter,
            limits: properties.limits,
            device_type: properties.device_type,
            memory,
            #[cfg(target_os = "linux")]
            dma_buf,
            #[cfg(target_os = "linux")]
            drm_modifiers,
        });
        let paged = if profile == Profile::Paged {
            Some(PagedPipelines {
                pipelines: Pipelines::new(device.clone())?,
                backdrop: crate::window::backdrop::BackdropPipelines::new(device.clone())?,
            })
        } else {
            None
        };
        let mut semaphore_type = vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
        let create = vk::SemaphoreCreateInfo::default().push_next(&mut semaphore_type);
        // SAFETY: Timeline semaphores were enabled at device creation.
        let timeline = unsafe { device.raw.create_semaphore(&create, None) }?;
        Ok(Self {
            device,
            paged,
            extensions: crate::extensions::Registry::default(),
            assets: Mutex::new(Assets::default()),
            glyph_assets: Mutex::new(GlyphAssets::default()),
            glyph_generation: AtomicU64::new(1),
            queue,
            queue_lock: Mutex::default(),
            physical_frames: Mutex::default(),
            frame_assets: Mutex::default(),
            timeline,
            submitted: AtomicU64::new(0),
            lost: AtomicBool::new(false),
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
        let value = self.submitted.load(Ordering::Relaxed).checked_add(1).ok_or(VulkanError::Invalid("Vulkan timeline exhausted"))?;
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
        self.observe(unsafe { self.device.raw.queue_submit2(self.queue, &[info], vk::Fence::null()) })?;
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
        self.observe(unsafe { self.device.raw.queue_wait_idle(self.queue) })
    }

    pub(crate) fn completed(&self) -> Result<u64, VulkanError> {
        // SAFETY: The device owns the live timeline.
        self.observe(unsafe { self.device.raw.get_semaphore_counter_value(self.timeline) })
    }

    pub(crate) fn observe<T>(&self, result: Result<T, vk::Result>) -> Result<T, VulkanError> {
        if matches!(result, Err(vk::Result::ERROR_DEVICE_LOST)) {
            self.mark_lost();
        }
        result.map_err(Into::into)
    }

    pub(crate) fn mark_lost(&self) {
        self.lost.store(true, Ordering::Release);
    }
}

fn supports_generated_draws(instance: &ash::Instance, device: vk::PhysicalDevice) -> bool {
    let mut generated = dgc::PhysicalDeviceDeviceGeneratedCommandsPropertiesEXT::default();
    let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut generated);
    // SAFETY: The device advertised EXT device-generated commands.
    unsafe { instance.get_physical_device_properties2(device, &mut properties) };
    let stages = vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT;
    generated.supported_indirect_commands_shader_stages.contains(stages)
        && generated.max_indirect_sequence_count >= 1
        && generated.max_indirect_commands_token_count >= 1
        && generated.max_indirect_commands_indirect_stride >= size_of::<vk::DrawIndirectCommand>() as u32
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
        self.completion_status().unwrap_or(false)
    }

    pub fn completion_status(&self) -> Result<bool, VulkanError> {
        Ok(self.context.completed()? >= self.value)
    }

    pub fn epoch(&self) -> u64 {
        self.value
    }

    pub fn wait(&self) -> Result<(), VulkanError> {
        let semaphores = [self.context.timeline];
        let values = [self.value];
        let info = vk::SemaphoreWaitInfo::default().semaphores(&semaphores).values(&values);
        // SAFETY: This submission retains the live timeline and its assigned value.
        self.context.observe(unsafe { self.context.device.raw.wait_semaphores(&info, u64::MAX) })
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
