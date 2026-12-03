//! Validation shared by native device initialization and GPU smoke tests.

use octara_core::model::diagnostics::{Diagnostic, codes};

/// The native GPU initialization error retained by hosts and inspection tools.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsupportedGpuHardware(pub Diagnostic);

impl std::fmt::Display for UnsupportedGpuHardware {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.0.code, self.0.message)
    }
}

impl std::error::Error for UnsupportedGpuHardware {}

impl UnsupportedGpuHardware {
    pub fn new(reason: impl Into<String>) -> Self {
        Self(Diagnostic::new(&codes::UNSUPPORTED_GPU_HARDWARE, reason))
    }
}

pub fn require_apple7(supports_apple7: bool) -> Result<(), UnsupportedGpuHardware> {
    if supports_apple7 {
        return Ok(());
    }
    Err(UnsupportedGpuHardware::new("Metal rendering requires Apple7 or later (M1 or A14) and macOS 15.4 or iOS 18.4 or later."))
}

/// The minimum number of scene texture bindings for the Modern Profile.
pub const VULKAN_BINDLESS_SAMPLED_IMAGES: u32 = 16_384;

/// The Vulkan capabilities queried before creating a logical device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VulkanCapabilities {
    pub vulkan_1_3: bool,
    pub descriptor_indexing: bool,
    pub runtime_descriptor_array: bool,
    pub descriptor_binding_partially_bound: bool,
    pub descriptor_binding_sampled_image_update_after_bind: bool,
    pub shader_sampled_image_array_non_uniform_indexing: bool,
    pub sampled_image_slots: u32,
    pub buffer_device_address: bool,
    pub subgroup_basic: bool,
    pub subgroup_arithmetic: bool,
    pub subgroup_ballot: bool,
    pub subgroup_shuffle: bool,
    pub subgroup_size: u32,
    pub shader_float16: bool,
    pub dynamic_rendering: bool,
    pub synchronization2: bool,
    pub scalar_block_layout: bool,
    pub draw_indirect_count: bool,
    pub timeline_semaphore: bool,
    pub max_compute_workgroup_invocations: u32,
}

impl VulkanCapabilities {
    pub fn validate(self) -> Result<(), UnsupportedGpuHardware> {
        let capabilities = [
            (self.vulkan_1_3, "Vulkan 1.3"),
            (self.descriptor_indexing, "descriptorIndexing"),
            (self.runtime_descriptor_array, "runtimeDescriptorArray"),
            (self.descriptor_binding_partially_bound, "descriptorBindingPartiallyBound"),
            (self.descriptor_binding_sampled_image_update_after_bind, "descriptorBindingSampledImageUpdateAfterBind"),
            (self.shader_sampled_image_array_non_uniform_indexing, "shaderSampledImageArrayNonUniformIndexing"),
            (self.sampled_image_slots >= VULKAN_BINDLESS_SAMPLED_IMAGES, "at least 16,384 bindless sampled-image slots"),
            (self.buffer_device_address, "bufferDeviceAddress"),
            (self.subgroup_basic, "subgroup basic"),
            (self.subgroup_arithmetic, "subgroup arithmetic"),
            (self.subgroup_ballot, "subgroup ballot"),
            (self.subgroup_shuffle, "subgroup shuffle"),
            (self.subgroup_size >= 16, "subgroup size of at least 16"),
            (self.shader_float16, "shaderFloat16"),
            (self.dynamic_rendering, "dynamicRendering"),
            (self.synchronization2, "synchronization2"),
            (self.scalar_block_layout, "scalarBlockLayout"),
            (self.draw_indirect_count, "drawIndirectCount"),
            (self.timeline_semaphore, "timelineSemaphore"),
            (self.max_compute_workgroup_invocations >= 256, "at least 256 compute workgroup invocations"),
        ];
        if capabilities.iter().all(|(supported, _)| *supported) {
            return Ok(());
        }
        let missing = capabilities.into_iter().filter_map(|(supported, name)| (!supported).then_some(name)).collect::<Vec<_>>().join(", ");
        Err(UnsupportedGpuHardware::new(format!("Missing required Vulkan capabilities: {missing}.")))
    }
}
