//! Vulkan 1.3 loader, physical device selection, and shared queue ownership.

use ash::{Entry, ext, google, khr, vk};
use core::ffi::CStr;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use crate::surface::Surface;

pub struct Instance {
    entry: Entry,
    raw: ash::Instance,
    extensions: Vec<vk::ExtensionProperties>,
}

impl Instance {
    pub fn new() -> Result<Arc<Self>, String> {
        // SAFETY: The loader stays owned by the instance and every device and surface.
        let entry = unsafe { Entry::load() }.map_err(|error| format!("Could not load Vulkan: {error}"))?;
        // SAFETY: These loader queries have no inputs beyond the live entry.
        let version = log_vk("query Vulkan loader version", unsafe { entry.try_enumerate_instance_version() })?;
        if version.is_none_or(|version| version < vk::API_VERSION_1_3) {
            return Err("Vulkan 1.3 or newer is required".into());
        }
        // SAFETY: The entry is live and no layer-specific extension list is requested.
        let extensions = log_vk("enumerate Vulkan instance extensions", unsafe { entry.enumerate_instance_extension_properties(None) })?;
        let wsi = has_extension(&extensions, khr::surface::NAME);
        let names = [khr::surface::NAME, khr::wayland_surface::NAME, khr::xcb_surface::NAME, khr::xlib_surface::NAME];
        let enabled: Vec<_> = names.into_iter().filter(|name| wsi && has_extension(&extensions, name)).map(CStr::as_ptr).collect();
        let app = vk::ApplicationInfo::default().application_name(c"Octara").engine_name(c"Octara").api_version(vk::API_VERSION_1_3);
        let create = vk::InstanceCreateInfo::default().application_info(&app).enabled_extension_names(&enabled);
        // SAFETY: The creation pointers reference a live app descriptor and advertised static names.
        let raw = log_vk("create Vulkan 1.3 instance", unsafe { entry.create_instance(&create, None) })?;
        Ok(Arc::new(Self { entry, raw, extensions }))
    }

    pub fn raw(&self) -> &ash::Instance {
        &self.raw
    }

    pub fn entry(&self) -> &Entry {
        &self.entry
    }

    pub(crate) fn has_extension(&self, name: &CStr) -> bool {
        has_extension(&self.extensions, name)
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: Devices and surfaces retain this instance until their destruction completes.
        unsafe { self.raw.destroy_instance(None) };
    }
}

/// Optional features negotiated together with the Vulkan 1.3 core requirements.
#[derive(Clone, Copy, Debug, Default)]
pub struct DeviceCapabilities {
    pub dma_buf: bool,
    pub external_semaphore_fd: bool,
    pub present_id: bool,
    pub present_wait: bool,
    pub display_timing: bool,
    pub bindless_textures: u32,
    pub mesh_shaders: bool,
    pub timestamp_valid_bits: u32,
    /// Arithmetic compute subgroup width, or zero when the graphics queue uses CPU ranges.
    pub compute_subgroup_width: u32,
}

pub struct Device {
    instance: Arc<Instance>,
    raw: ash::Device,
    physical: vk::PhysicalDevice,
    queue: Mutex<vk::Queue>,
    family: u32,
    properties: vk::PhysicalDeviceProperties,
    memory: vk::PhysicalDeviceMemoryProperties,
    depth_format: vk::Format,
    capabilities: DeviceCapabilities,
    pub(crate) mesh: Option<ext::mesh_shader::Device>,
    lost: AtomicBool,
}

impl Device {
    /// Select a Vulkan 1.3 graphics device. The surface is optional for offscreen targets.
    pub fn new(instance: Arc<Instance>, surface: Option<&Surface>) -> Result<Arc<Self>, String> {
        if surface.is_some_and(|surface| !Arc::ptr_eq(&instance, surface.instance())) {
            return Err("The Vulkan surface uses a different instance".into());
        }
        // SAFETY: The loader and instance stay alive throughout device selection.
        let physicals = log_vk("enumerate Vulkan adapters", unsafe { instance.raw.enumerate_physical_devices() })?;
        let mut candidates = Vec::new();
        for physical in physicals {
            if let Some(candidate) = Candidate::find(&instance, physical, surface)? {
                candidates.push(candidate);
            }
        }
        let selected = candidates
            .into_iter()
            .max_by_key(|candidate| candidate.priority())
            .ok_or("No Vulkan 1.3 device supports Octara's graphics queue, buffer addresses, image formats, and storage bindings")?;

        let enabled_extensions = selected.extensions(surface.is_some());
        let mut features13 = vk::PhysicalDeviceVulkan13Features::default()
            .dynamic_rendering(true)
            .synchronization2(true)
            .compute_full_subgroups(selected.capabilities.compute_subgroup_width != 0);
        let indexed = selected.capabilities.bindless_textures != 0;
        let mut features12 = vk::PhysicalDeviceVulkan12Features::default()
            .timeline_semaphore(true)
            .buffer_device_address(true)
            .runtime_descriptor_array(indexed)
            .shader_sampled_image_array_non_uniform_indexing(indexed);
        let base_features = vk::PhysicalDeviceFeatures::default().shader_int64(selected.shader_int64);
        let mut present_id = vk::PhysicalDevicePresentIdFeaturesKHR::default().present_id(true);
        let mut present_wait = vk::PhysicalDevicePresentWaitFeaturesKHR::default().present_wait(true);
        let mut mesh = vk::PhysicalDeviceMeshShaderFeaturesEXT::default().mesh_shader(true);
        let queue_info = [vk::DeviceQueueCreateInfo::default().queue_family_index(selected.family).queue_priorities(&[1.0])];
        let mut create = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queue_info)
            .enabled_features(&base_features)
            .enabled_extension_names(&enabled_extensions)
            .push_next(&mut features13)
            .push_next(&mut features12);
        if selected.capabilities.present_id {
            create = create.push_next(&mut present_id);
        }
        if selected.capabilities.present_wait {
            create = create.push_next(&mut present_wait);
        }
        if selected.capabilities.mesh_shaders {
            create = create.push_next(&mut mesh);
        }
        // SAFETY: The candidate advertised all feature bits, extension names, and the selected queue family.
        let raw = log_vk("create Vulkan device", unsafe { instance.raw.create_device(selected.physical, &create, None) })?;
        // SAFETY: Device creation requested the first queue in this family.
        let queue = unsafe { raw.get_device_queue(selected.family, 0) };
        // SAFETY: The selected physical device belongs to the live instance.
        let memory = unsafe { instance.raw.get_physical_device_memory_properties(selected.physical) };
        let mesh = selected.capabilities.mesh_shaders.then(|| ext::mesh_shader::Device::new(instance.raw(), &raw));
        Ok(Arc::new(Self {
            instance,
            raw,
            physical: selected.physical,
            queue: Mutex::new(queue),
            family: selected.family,
            properties: selected.properties,
            memory,
            depth_format: selected.depth_format,
            capabilities: selected.capabilities,
            mesh,
            lost: AtomicBool::new(false),
        }))
    }

    pub fn instance(&self) -> &Instance {
        &self.instance
    }

    pub(crate) fn instance_arc(&self) -> &Arc<Instance> {
        &self.instance
    }

    pub fn raw(&self) -> &ash::Device {
        &self.raw
    }

    pub fn physical(&self) -> vk::PhysicalDevice {
        self.physical
    }

    pub fn properties(&self) -> &vk::PhysicalDeviceProperties {
        &self.properties
    }

    pub fn memory_properties(&self) -> &vk::PhysicalDeviceMemoryProperties {
        &self.memory
    }

    pub fn depth_format(&self) -> vk::Format {
        self.depth_format
    }

    pub fn capabilities(&self) -> DeviceCapabilities {
        self.capabilities
    }

    pub fn queue_family(&self) -> u32 {
        self.family
    }

    /// Choose a matching memory type, preferring all requested locality flags.
    pub fn memory_type(&self, mask: u32, required: vk::MemoryPropertyFlags, preferred: vk::MemoryPropertyFlags) -> Option<u32> {
        let types = &self.memory.memory_types[..self.memory.memory_type_count as usize];
        let mut candidates =
            types.iter().enumerate().filter(|&(index, memory)| mask & (1 << index) != 0 && memory.property_flags.contains(required));
        candidates
            .clone()
            .find(|(_, memory)| memory.property_flags.contains(preferred))
            .or_else(|| candidates.next())
            .map(|(index, _)| index as u32)
    }

    /// Serialize access to the shared graphics and presentation queue.
    pub fn with_queue<T>(&self, run: impl FnOnce(vk::Queue) -> T) -> T {
        let queue = self.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        run(*queue)
    }

    pub fn idle(&self) -> Result<(), String> {
        // SAFETY: The one queue owned by the device is locked for this wait.
        self.with_queue(|_| self.check("wait for Vulkan device", unsafe { self.raw.device_wait_idle() }))
    }

    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }

    pub fn check<T>(&self, operation: &str, result: Result<T, vk::Result>) -> Result<T, String> {
        if matches!(&result, Err(vk::Result::ERROR_DEVICE_LOST)) {
            self.lost.store(true, Ordering::Release);
        }
        log_vk(operation, result)
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.idle();
        // SAFETY: Every resource using this device retains it until its own destruction.
        unsafe { self.raw.destroy_device(None) };
    }
}

pub(crate) fn log_vk<T>(operation: &str, result: Result<T, vk::Result>) -> Result<T, String> {
    result.map_err(|error| format!("Vulkan could not {operation}: {error:?}"))
}

fn has_extension(extensions: &[vk::ExtensionProperties], name: &CStr) -> bool {
    extensions.iter().any(|extension| extension.extension_name_as_c_str().ok() == Some(name))
}

struct Candidate {
    physical: vk::PhysicalDevice,
    properties: vk::PhysicalDeviceProperties,
    family: u32,
    depth_format: vk::Format,
    shader_int64: bool,
    capabilities: DeviceCapabilities,
}

impl Candidate {
    fn find(instance: &Instance, physical: vk::PhysicalDevice, surface: Option<&Surface>) -> Result<Option<Self>, String> {
        let raw = instance.raw();
        // SAFETY: The adapter was enumerated by this instance.
        let properties = unsafe { raw.get_physical_device_properties(physical) };
        let storage = crate::pipeline::DRAW_STORAGE_BINDINGS;
        if properties.api_version < vk::API_VERSION_1_3
            || properties.limits.max_per_stage_descriptor_storage_buffers < storage
            || properties.limits.max_descriptor_set_storage_buffers < storage
        {
            return Ok(None);
        }
        // SAFETY: The live adapter supports all queried core properties.
        let extensions = log_vk("enumerate Vulkan device extensions", unsafe { raw.enumerate_device_extension_properties(physical) })?;
        let has = |name| has_extension(&extensions, name);
        if surface.is_some() && !has(khr::swapchain::NAME) {
            return Ok(None);
        }
        let timing = surface.is_some() && has(google::display_timing::NAME);
        let id = surface.is_some() && has(khr::present_id::NAME);
        let wait = id && has(khr::present_wait::NAME);
        let mesh_supported = has(ext::mesh_shader::NAME) && std::env::var_os("OCTARA_DISABLE_MESH").is_none();
        let mut features12 = vk::PhysicalDeviceVulkan12Features::default();
        let mut features13 = vk::PhysicalDeviceVulkan13Features::default();
        let mut present_id = vk::PhysicalDevicePresentIdFeaturesKHR::default();
        let mut present_wait = vk::PhysicalDevicePresentWaitFeaturesKHR::default();
        let mut mesh = vk::PhysicalDeviceMeshShaderFeaturesEXT::default();
        let mut features = vk::PhysicalDeviceFeatures2::default().push_next(&mut features13).push_next(&mut features12);
        if id {
            features = features.push_next(&mut present_id);
        }
        if wait {
            features = features.push_next(&mut present_wait);
        }
        if mesh_supported {
            features = features.push_next(&mut mesh);
        }
        // SAFETY: The feature chain contains core structs and only the advertised presentation extensions.
        unsafe { raw.get_physical_device_features2(physical, &mut features) };
        let shader_int64 = features.features.shader_int64 == vk::TRUE;
        if features13.dynamic_rendering == vk::FALSE
            || features13.synchronization2 == vk::FALSE
            || features12.timeline_semaphore == vk::FALSE
            || features12.buffer_device_address == vk::FALSE
        {
            return Ok(None);
        }

        let limits = properties.limits;
        let bindless_textures = if features12.runtime_descriptor_array == vk::TRUE
            && features12.shader_sampled_image_array_non_uniform_indexing == vk::TRUE
            && limits.max_bound_descriptor_sets >= 2
        {
            limits
                .max_per_stage_descriptor_sampled_images
                .min(limits.max_descriptor_set_sampled_images)
                .saturating_sub(2)
                .min(limits.max_per_stage_resources.saturating_sub(11))
                .min(1024)
        } else {
            0
        };
        let rgba16 = vk::Format::R16G16B16A16_SFLOAT;
        let required = vk::FormatFeatureFlags::COLOR_ATTACHMENT
            | vk::FormatFeatureFlags::COLOR_ATTACHMENT_BLEND
            | vk::FormatFeatureFlags::SAMPLED_IMAGE
            | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR
            | vk::FormatFeatureFlags::TRANSFER_SRC
            | vk::FormatFeatureFlags::TRANSFER_DST;
        // SAFETY: The formats are core constants and the adapter belongs to this instance.
        let format = |format| unsafe { raw.get_physical_device_format_properties(physical, format).optimal_tiling_features };
        if !format(rgba16).contains(required) {
            return Ok(None);
        }
        let depth_format = [vk::Format::D32_SFLOAT, vk::Format::D16_UNORM]
            .into_iter()
            .find(|&depth| format(depth).contains(vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT));
        let Some(depth_format) = depth_format else { return Ok(None) };
        let mut subgroup = vk::PhysicalDeviceSubgroupProperties::default();
        let mut properties2 = vk::PhysicalDeviceProperties2::default().push_next(&mut subgroup);
        // SAFETY: The output chain contains the core subgroup properties of this adapter.
        unsafe { raw.get_physical_device_properties2(physical, &mut properties2) };
        let compute_subgroup_width = if features13.compute_full_subgroups == vk::TRUE
            && subgroup.supported_stages.contains(vk::ShaderStageFlags::COMPUTE)
            && subgroup.supported_operations.contains(vk::SubgroupFeatureFlags::BASIC | vk::SubgroupFeatureFlags::ARITHMETIC)
            && (2..=limits.max_compute_work_group_size[0].min(limits.max_compute_work_group_invocations)).contains(&subgroup.subgroup_size)
        {
            subgroup.subgroup_size
        } else {
            0
        };
        // SAFETY: The live adapter supports queue family queries.
        let families = unsafe { raw.get_physical_device_queue_family_properties(physical) };
        for (family, queue) in (0..).zip(families) {
            if queue.queue_count == 0 || !queue.queue_flags.contains(vk::QueueFlags::GRAPHICS) {
                continue;
            }
            if let Some(surface) = surface
                && !surface.supports(physical, family)?
            {
                continue;
            }
            let capabilities = DeviceCapabilities {
                dma_buf: has(khr::external_memory_fd::NAME)
                    && has(ext::external_memory_dma_buf::NAME)
                    && has(ext::image_drm_format_modifier::NAME),
                external_semaphore_fd: has(khr::external_semaphore_fd::NAME),
                present_id: id && present_id.present_id == vk::TRUE,
                present_wait: wait && present_id.present_id == vk::TRUE && present_wait.present_wait == vk::TRUE,
                display_timing: timing,
                bindless_textures,
                mesh_shaders: mesh_supported && mesh.mesh_shader == vk::TRUE,
                timestamp_valid_bits: queue.timestamp_valid_bits,
                compute_subgroup_width: if queue.queue_flags.contains(vk::QueueFlags::COMPUTE) { compute_subgroup_width } else { 0 },
            };
            return Ok(Some(Self { physical, properties, family, depth_format, shader_int64, capabilities }));
        }
        Ok(None)
    }

    fn priority(&self) -> u8 {
        match self.properties.device_type {
            vk::PhysicalDeviceType::DISCRETE_GPU => 4,
            vk::PhysicalDeviceType::INTEGRATED_GPU => 3,
            vk::PhysicalDeviceType::VIRTUAL_GPU => 2,
            vk::PhysicalDeviceType::CPU => 1,
            _ => 0,
        }
    }

    fn extensions(&self, surface: bool) -> Vec<*const std::ffi::c_char> {
        let mut names = Vec::new();
        if surface {
            names.push(khr::swapchain::NAME);
        }
        if self.capabilities.dma_buf {
            names.extend([khr::external_memory_fd::NAME, ext::external_memory_dma_buf::NAME, ext::image_drm_format_modifier::NAME]);
        }
        if self.capabilities.external_semaphore_fd {
            names.push(khr::external_semaphore_fd::NAME);
        }
        if self.capabilities.present_id {
            names.push(khr::present_id::NAME);
        }
        if self.capabilities.present_wait {
            names.push(khr::present_wait::NAME);
        }
        if self.capabilities.display_timing {
            names.push(google::display_timing::NAME);
        }
        if self.capabilities.mesh_shaders {
            names.push(ext::mesh_shader::NAME);
        }
        names.into_iter().map(CStr::as_ptr).collect()
    }
}
