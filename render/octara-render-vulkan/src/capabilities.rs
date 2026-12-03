use crate::dgc;
use crate::glyphs::ATLAS_LAYERS;
use ash::{Entry, Instance, khr, vk};
use octara_core::model::diagnostics::Diagnostic;
use octara_render::capabilities::{UnsupportedGpuHardware, VulkanCapabilities};
use std::{
    ffi::CStr,
    sync::{Arc, Mutex, OnceLock, Weak},
};

/// A graphics/compute queue on a physical device that meets the renderer floor.
#[derive(Clone, Copy, Debug)]
pub struct Adapter {
    pub physical_device: vk::PhysicalDevice,
    pub queue_family: u32,
    pub(crate) api_version: u32,
}

pub struct Probe {
    // Keep the loader library alive while the instance refers to its entry points.
    entry: Entry,
    instance: Instance,
    api_version: u32,
}

impl Probe {
    pub fn new() -> Result<Self, Diagnostic> {
        // SAFETY: ash owns the loader and checks that its entry points can be loaded.
        let entry = unsafe { Entry::load() }.map_err(|error| unsupported(format!("Vulkan loader unavailable: {error}")))?;
        // SAFETY: The entry loader is retained through the call.
        let version = unsafe { entry.try_enumerate_instance_version() }
            .map_err(|error| unsupported(format!("could not query the Vulkan API version: {error}")))?
            .unwrap_or(vk::API_VERSION_1_0);
        if version < vk::API_VERSION_1_3 {
            return Err(unsupported("the Vulkan loader does not support Vulkan 1.3"));
        }
        let api_version = version.min(dgc::API_VERSION_1_4);
        let application = vk::ApplicationInfo::default().application_name(c"Octara").api_version(api_version);
        // SAFETY: No layer is enabled and the loaded library is alive.
        let available = unsafe { entry.enumerate_instance_extension_properties(None) }
            .map_err(|error| unsupported(format!("could not enumerate Vulkan instance extensions: {error}")))?;
        let wanted = [
            khr::surface::NAME,
            #[cfg(target_os = "linux")]
            khr::wayland_surface::NAME,
            #[cfg(target_os = "linux")]
            khr::xcb_surface::NAME,
            #[cfg(target_os = "linux")]
            khr::xlib_surface::NAME,
            #[cfg(target_os = "windows")]
            khr::win32_surface::NAME,
            #[cfg(target_os = "android")]
            khr::android_surface::NAME,
        ];
        let extensions = wanted
            .into_iter()
            .filter(|&name| available.iter().any(|extension| extension.extension_name_as_c_str() == Ok(name)))
            .map(CStr::as_ptr)
            .collect::<Vec<_>>();
        let create = vk::InstanceCreateInfo::default().application_info(&application).enabled_extension_names(&extensions);
        // SAFETY: All instance creation arguments are initialized for the duration of the call.
        let instance = unsafe { entry.create_instance(&create, None) }
            .map_err(|error| unsupported(format!("could not open a Vulkan 1.3 instance: {error}")))?;
        Ok(Self { entry, instance, api_version })
    }

    pub fn instance(&self) -> &Instance {
        &self.instance
    }

    pub(crate) fn shared() -> Result<Arc<Self>, Diagnostic> {
        static INSTANCE: OnceLock<Mutex<Weak<Probe>>> = OnceLock::new();
        let mut current = INSTANCE.get_or_init(Mutex::default).lock().unwrap();
        if let Some(probe) = current.upgrade() {
            return Ok(probe);
        }
        let probe = Arc::new(Self::new()?);
        *current = Arc::downgrade(&probe);
        Ok(probe)
    }

    pub(crate) fn entry(&self) -> &Entry {
        &self.entry
    }

    pub fn select_adapter(&self) -> Result<Adapter, Diagnostic> {
        self.select_adapter_matching(|_, _| true)
    }

    pub(crate) fn select_adapter_matching(
        &self,
        mut supports_queue: impl FnMut(vk::PhysicalDevice, u32) -> bool,
    ) -> Result<Adapter, Diagnostic> {
        // SAFETY: The physical handles remain valid for the lifetime of this instance.
        let devices = unsafe { self.instance.enumerate_physical_devices() }
            .map_err(|error| unsupported(format!("could not enumerate Vulkan physical devices: {error}")))?;
        let mut rejected = Vec::new();
        for physical_device in devices {
            match self.check_adapter(physical_device, &mut supports_queue) {
                Ok(adapter) => return Ok(adapter),
                Err(error) => rejected.push(error),
            }
        }
        if rejected.is_empty() {
            return Err(unsupported("the Vulkan loader reported no physical devices"));
        }
        Err(unsupported(rejected.join("; ")))
    }

    fn check_adapter(
        &self,
        physical_device: vk::PhysicalDevice,
        supports_queue: &mut impl FnMut(vk::PhysicalDevice, u32) -> bool,
    ) -> Result<Adapter, String> {
        let mut subgroup = vk::PhysicalDeviceSubgroupProperties::default();
        let mut descriptors = vk::PhysicalDeviceDescriptorIndexingProperties::default();
        let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut subgroup).push_next(&mut descriptors);
        // SAFETY: The instance owns the physical device, and the output chain remains live during this call.
        unsafe { self.instance.get_physical_device_properties2(physical_device, &mut properties) };
        let properties = properties.properties;
        let name = properties.device_name_as_c_str().map_or_else(|_| "Unknown Vulkan device".into(), |name| name.to_string_lossy());
        let api_version = self.api_version.min(properties.api_version);
        if api_version < vk::API_VERSION_1_3 {
            return Err(format!("{name} does not support Vulkan 1.3"));
        }

        let mut v12 = vk::PhysicalDeviceVulkan12Features::default();
        let mut v13 = vk::PhysicalDeviceVulkan13Features::default();
        let mut features = vk::PhysicalDeviceFeatures2::default().push_next(&mut v12).push_next(&mut v13);
        // SAFETY: Vulkan 1.3 devices provide both Vulkan core feature structs.
        unsafe { self.instance.get_physical_device_features2(physical_device, &mut features) };
        let caps = VulkanCapabilities {
            vulkan_1_3: true,
            descriptor_indexing: v12.descriptor_indexing == vk::TRUE,
            runtime_descriptor_array: v12.runtime_descriptor_array == vk::TRUE,
            descriptor_binding_partially_bound: v12.descriptor_binding_partially_bound == vk::TRUE,
            descriptor_binding_sampled_image_update_after_bind: v12.descriptor_binding_sampled_image_update_after_bind == vk::TRUE,
            shader_sampled_image_array_non_uniform_indexing: v12.shader_sampled_image_array_non_uniform_indexing == vk::TRUE,
            sampled_image_slots: descriptors
                .max_per_stage_descriptor_update_after_bind_sampled_images
                .min(descriptors.max_descriptor_set_update_after_bind_sampled_images)
                .min(descriptors.max_per_stage_update_after_bind_resources.saturating_sub(1))
                .min(descriptors.max_update_after_bind_descriptors_in_all_pools.saturating_sub(1))
                .saturating_sub(ATLAS_LAYERS),
            buffer_device_address: v12.buffer_device_address == vk::TRUE,
            subgroup_basic: subgroup.supported_operations.contains(vk::SubgroupFeatureFlags::BASIC),
            subgroup_arithmetic: subgroup.supported_operations.contains(vk::SubgroupFeatureFlags::ARITHMETIC),
            subgroup_ballot: subgroup.supported_operations.contains(vk::SubgroupFeatureFlags::BALLOT),
            subgroup_shuffle: subgroup.supported_operations.contains(vk::SubgroupFeatureFlags::SHUFFLE),
            subgroup_size: subgroup.subgroup_size,
            shader_float16: v12.shader_float16 == vk::TRUE,
            dynamic_rendering: v13.dynamic_rendering == vk::TRUE,
            synchronization2: v13.synchronization2 == vk::TRUE,
            scalar_block_layout: v12.scalar_block_layout == vk::TRUE,
            draw_indirect_count: v12.draw_indirect_count == vk::TRUE,
            timeline_semaphore: v12.timeline_semaphore == vk::TRUE,
            max_compute_workgroup_invocations: properties.limits.max_compute_work_group_invocations,
        };
        caps.validate().map_err(|error| format!("{name} cannot use the Vulkan Modern Profile. {}", error.0.message))?;
        if v13.maintenance4 != vk::TRUE {
            return Err(format!("{name} does not support SPIR-V local workgroup size IDs"));
        }
        if !subgroup.supported_stages.contains(vk::ShaderStageFlags::COMPUTE) {
            return Err(format!("{name} does not support compute subgroups"));
        }

        // SAFETY: The instance owns the enumerated physical device.
        let queues = unsafe { self.instance.get_physical_device_queue_family_properties(physical_device) };
        let required_queues = vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE;
        let queue_family = queues
            .iter()
            .enumerate()
            .find_map(|(index, queue)| {
                (queue.queue_count > 0 && queue.queue_flags.contains(required_queues) && supports_queue(physical_device, index as u32))
                    .then_some(index)
            })
            .ok_or_else(|| format!("{name} has no graphics and compute queue family"))?;
        Ok(Adapter { physical_device, queue_family: queue_family as u32, api_version })
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        // SAFETY: The probe exclusively owns the instance.
        unsafe { self.instance.destroy_instance(None) };
    }
}

fn unsupported(message: impl Into<String>) -> Diagnostic {
    UnsupportedGpuHardware::new(message).0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_a_vulkan_1_3_adapter_with_required_features() {
        match Probe::new().and_then(|probe| probe.select_adapter()) {
            Ok(adapter) => assert_ne!(adapter.physical_device, vk::PhysicalDevice::null()),
            Err(error) if std::env::var_os("OCTARA_REQUIRE_GPU").is_some_and(|value| value == "1") => {
                panic!("{}: {}", error.code, error.message);
            }
            Err(error) => assert_eq!(error.code, &octara_core::model::diagnostics::codes::UNSUPPORTED_GPU_HARDWARE),
        }
    }
}
