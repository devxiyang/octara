//! Raw Khronos C-ABI bindings for Vulkan 1.4 constants and `VK_EXT_device_generated_commands`
//! layered cleanly on top of crates.io `ash 0.38`.

use ash::vk;
use std::{
    ffi::{CStr, c_void},
    marker::PhantomData,
    mem, ptr,
};

pub(crate) const API_VERSION_1_4: u32 = vk::make_api_version(0, 1, 4, 0);
pub(crate) const EXTENSION_NAME: &CStr = c"VK_EXT_device_generated_commands";
pub(crate) const PREPROCESS_BUFFER_USAGE: vk::BufferUsageFlags2KHR = vk::BufferUsageFlags2KHR::from_raw(1u64 << 31);
pub(crate) const COMMAND_PREPROCESS_STAGE: vk::PipelineStageFlags2 = vk::PipelineStageFlags2::from_raw(1u64 << 17);
pub(crate) const COMMAND_PREPROCESS_READ: vk::AccessFlags2 = vk::AccessFlags2::from_raw(1u64 << 17);

const STYPE_FEATURES: vk::StructureType = vk::StructureType::from_raw(1_000_572_000);
const STYPE_PROPERTIES: vk::StructureType = vk::StructureType::from_raw(1_000_572_001);
const STYPE_MEMORY_REQUIREMENTS: vk::StructureType = vk::StructureType::from_raw(1_000_572_002);
const STYPE_GENERATED_COMMANDS_INFO: vk::StructureType = vk::StructureType::from_raw(1_000_572_004);
const STYPE_LAYOUT_CREATE_INFO: vk::StructureType = vk::StructureType::from_raw(1_000_572_006);
const STYPE_LAYOUT_TOKEN: vk::StructureType = vk::StructureType::from_raw(1_000_572_007);
const STYPE_PIPELINE_INFO: vk::StructureType = vk::StructureType::from_raw(1_000_572_013);

#[repr(transparent)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct IndirectCommandsLayoutEXT(pub(crate) u64);

impl IndirectCommandsLayoutEXT {
    pub(crate) const fn null() -> Self {
        Self(0)
    }
}

#[repr(transparent)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct IndirectExecutionSetEXT(pub(crate) u64);

#[repr(transparent)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct IndirectCommandsTokenTypeEXT(pub(crate) i32);

impl IndirectCommandsTokenTypeEXT {
    pub(crate) const DRAW: Self = Self(6);
}

#[repr(C)]
#[derive(Copy, Clone)]
pub(crate) struct PhysicalDeviceDeviceGeneratedCommandsFeaturesEXT<'a> {
    pub(crate) s_type: vk::StructureType,
    pub(crate) p_next: *mut c_void,
    pub(crate) device_generated_commands: vk::Bool32,
    pub(crate) dynamic_generated_pipeline_layout: vk::Bool32,
    _marker: PhantomData<&'a ()>,
}

impl Default for PhysicalDeviceDeviceGeneratedCommandsFeaturesEXT<'_> {
    fn default() -> Self {
        Self {
            s_type: STYPE_FEATURES,
            p_next: ptr::null_mut(),
            device_generated_commands: vk::FALSE,
            dynamic_generated_pipeline_layout: vk::FALSE,
            _marker: PhantomData,
        }
    }
}

unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for PhysicalDeviceDeviceGeneratedCommandsFeaturesEXT<'_> {}
unsafe impl vk::ExtendsDeviceCreateInfo for PhysicalDeviceDeviceGeneratedCommandsFeaturesEXT<'_> {}

#[repr(C)]
#[derive(Copy, Clone)]
pub(crate) struct PhysicalDeviceDeviceGeneratedCommandsPropertiesEXT<'a> {
    pub(crate) s_type: vk::StructureType,
    pub(crate) p_next: *mut c_void,
    pub(crate) max_indirect_pipeline_count: u32,
    pub(crate) max_indirect_shader_object_count: u32,
    pub(crate) max_indirect_sequence_count: u32,
    pub(crate) max_indirect_commands_token_count: u32,
    pub(crate) max_indirect_commands_token_offset: u32,
    pub(crate) max_indirect_commands_indirect_stride: u32,
    pub(crate) supported_indirect_commands_input_modes: u32,
    pub(crate) supported_indirect_commands_shader_stages: vk::ShaderStageFlags,
    pub(crate) supported_indirect_commands_shader_stages_pipeline_binding: vk::ShaderStageFlags,
    pub(crate) supported_indirect_commands_shader_stages_shader_binding: vk::ShaderStageFlags,
    pub(crate) device_generated_commands_transform_feedback: vk::Bool32,
    pub(crate) device_generated_commands_multi_draw_indirect_count: vk::Bool32,
    _marker: PhantomData<&'a ()>,
}

impl Default for PhysicalDeviceDeviceGeneratedCommandsPropertiesEXT<'_> {
    fn default() -> Self {
        Self {
            s_type: STYPE_PROPERTIES,
            p_next: ptr::null_mut(),
            max_indirect_pipeline_count: 0,
            max_indirect_shader_object_count: 0,
            max_indirect_sequence_count: 0,
            max_indirect_commands_token_count: 0,
            max_indirect_commands_token_offset: 0,
            max_indirect_commands_indirect_stride: 0,
            supported_indirect_commands_input_modes: 0,
            supported_indirect_commands_shader_stages: vk::ShaderStageFlags::empty(),
            supported_indirect_commands_shader_stages_pipeline_binding: vk::ShaderStageFlags::empty(),
            supported_indirect_commands_shader_stages_shader_binding: vk::ShaderStageFlags::empty(),
            device_generated_commands_transform_feedback: vk::FALSE,
            device_generated_commands_multi_draw_indirect_count: vk::FALSE,
            _marker: PhantomData,
        }
    }
}

unsafe impl vk::ExtendsPhysicalDeviceProperties2 for PhysicalDeviceDeviceGeneratedCommandsPropertiesEXT<'_> {}

#[repr(C)]
#[derive(Copy, Clone)]
pub(crate) struct IndirectCommandsLayoutTokenEXT<'a> {
    pub(crate) s_type: vk::StructureType,
    pub(crate) p_next: *const c_void,
    pub(crate) ty: IndirectCommandsTokenTypeEXT,
    pub(crate) data: *const c_void,
    pub(crate) offset: u32,
    _marker: PhantomData<&'a ()>,
}

impl IndirectCommandsLayoutTokenEXT<'_> {
    pub(crate) fn draw(offset: u32) -> Self {
        Self {
            s_type: STYPE_LAYOUT_TOKEN,
            p_next: ptr::null(),
            ty: IndirectCommandsTokenTypeEXT::DRAW,
            data: ptr::null(),
            offset,
            _marker: PhantomData,
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone)]
pub(crate) struct IndirectCommandsLayoutCreateInfoEXT<'a> {
    pub(crate) s_type: vk::StructureType,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
    pub(crate) shader_stages: vk::ShaderStageFlags,
    pub(crate) indirect_stride: u32,
    pub(crate) pipeline_layout: vk::PipelineLayout,
    pub(crate) token_count: u32,
    pub(crate) p_tokens: *const IndirectCommandsLayoutTokenEXT<'a>,
    _marker: PhantomData<&'a ()>,
}

impl<'a> IndirectCommandsLayoutCreateInfoEXT<'a> {
    pub(crate) fn new(shader_stages: vk::ShaderStageFlags, indirect_stride: u32, tokens: &'a [IndirectCommandsLayoutTokenEXT<'a>]) -> Self {
        Self {
            s_type: STYPE_LAYOUT_CREATE_INFO,
            p_next: ptr::null(),
            flags: 0,
            shader_stages,
            indirect_stride,
            pipeline_layout: vk::PipelineLayout::null(),
            token_count: tokens.len() as u32,
            p_tokens: tokens.as_ptr(),
            _marker: PhantomData,
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone)]
pub(crate) struct GeneratedCommandsPipelineInfoEXT<'a> {
    pub(crate) s_type: vk::StructureType,
    pub(crate) p_next: *mut c_void,
    pub(crate) pipeline: vk::Pipeline,
    _marker: PhantomData<&'a ()>,
}

impl GeneratedCommandsPipelineInfoEXT<'_> {
    pub(crate) fn new(pipeline: vk::Pipeline) -> Self {
        Self { s_type: STYPE_PIPELINE_INFO, p_next: ptr::null_mut(), pipeline, _marker: PhantomData }
    }
}

#[repr(C)]
#[derive(Copy, Clone)]
pub(crate) struct GeneratedCommandsMemoryRequirementsInfoEXT<'a> {
    pub(crate) s_type: vk::StructureType,
    pub(crate) p_next: *const c_void,
    pub(crate) indirect_execution_set: IndirectExecutionSetEXT,
    pub(crate) indirect_commands_layout: IndirectCommandsLayoutEXT,
    pub(crate) max_sequence_count: u32,
    pub(crate) max_draw_count: u32,
    _marker: PhantomData<&'a ()>,
}

impl<'a> GeneratedCommandsMemoryRequirementsInfoEXT<'a> {
    pub(crate) fn new(
        indirect_commands_layout: IndirectCommandsLayoutEXT,
        max_sequence_count: u32,
        pipeline: &'a mut GeneratedCommandsPipelineInfoEXT<'_>,
    ) -> Self {
        Self {
            s_type: STYPE_MEMORY_REQUIREMENTS,
            p_next: (pipeline as *mut GeneratedCommandsPipelineInfoEXT<'_>).cast(),
            indirect_execution_set: IndirectExecutionSetEXT(0),
            indirect_commands_layout,
            max_sequence_count,
            max_draw_count: 0,
            _marker: PhantomData,
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone)]
pub(crate) struct GeneratedCommandsInfoEXT<'a> {
    pub(crate) s_type: vk::StructureType,
    pub(crate) p_next: *const c_void,
    pub(crate) shader_stages: vk::ShaderStageFlags,
    pub(crate) indirect_execution_set: IndirectExecutionSetEXT,
    pub(crate) indirect_commands_layout: IndirectCommandsLayoutEXT,
    pub(crate) indirect_address: vk::DeviceAddress,
    pub(crate) indirect_address_size: vk::DeviceSize,
    pub(crate) preprocess_address: vk::DeviceAddress,
    pub(crate) preprocess_size: vk::DeviceSize,
    pub(crate) max_sequence_count: u32,
    pub(crate) sequence_count_address: vk::DeviceAddress,
    pub(crate) max_draw_count: u32,
    _marker: PhantomData<&'a ()>,
}

impl<'a> GeneratedCommandsInfoEXT<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        shader_stages: vk::ShaderStageFlags,
        indirect_commands_layout: IndirectCommandsLayoutEXT,
        indirect_address: vk::DeviceAddress,
        indirect_address_size: vk::DeviceSize,
        preprocess_address: vk::DeviceAddress,
        preprocess_size: vk::DeviceSize,
        max_sequence_count: u32,
        sequence_count_address: vk::DeviceAddress,
        pipeline: &'a mut GeneratedCommandsPipelineInfoEXT<'_>,
    ) -> Self {
        Self {
            s_type: STYPE_GENERATED_COMMANDS_INFO,
            p_next: (pipeline as *mut GeneratedCommandsPipelineInfoEXT<'_>).cast(),
            shader_stages,
            indirect_execution_set: IndirectExecutionSetEXT(0),
            indirect_commands_layout,
            indirect_address,
            indirect_address_size,
            preprocess_address,
            preprocess_size,
            max_sequence_count,
            sequence_count_address,
            max_draw_count: 0,
            _marker: PhantomData,
        }
    }
}

type PfnCreateIndirectCommandsLayoutExt = unsafe extern "system" fn(
    vk::Device,
    *const IndirectCommandsLayoutCreateInfoEXT<'_>,
    *const vk::AllocationCallbacks<'_>,
    *mut IndirectCommandsLayoutEXT,
) -> vk::Result;
type PfnDestroyIndirectCommandsLayoutExt =
    unsafe extern "system" fn(vk::Device, IndirectCommandsLayoutEXT, *const vk::AllocationCallbacks<'_>);
type PfnGetGeneratedCommandsMemoryRequirementsExt =
    unsafe extern "system" fn(vk::Device, *const GeneratedCommandsMemoryRequirementsInfoEXT<'_>, *mut vk::MemoryRequirements2<'_>);
type PfnCmdExecuteGeneratedCommandsExt = unsafe extern "system" fn(vk::CommandBuffer, vk::Bool32, *const GeneratedCommandsInfoEXT<'_>);

pub(crate) struct Device {
    pub(crate) create_indirect_commands_layout_ext: PfnCreateIndirectCommandsLayoutExt,
    pub(crate) destroy_indirect_commands_layout_ext: PfnDestroyIndirectCommandsLayoutExt,
    pub(crate) get_generated_commands_memory_requirements_ext: PfnGetGeneratedCommandsMemoryRequirementsExt,
    pub(crate) cmd_execute_generated_commands_ext: PfnCmdExecuteGeneratedCommandsExt,
}

impl Device {
    pub(crate) fn load(instance: &ash::Instance, device: &ash::Device) -> Option<Self> {
        let load = |name: &CStr| unsafe { instance.get_device_proc_addr(device.handle(), name.as_ptr()) };
        let create = load(c"vkCreateIndirectCommandsLayoutEXT")?;
        let destroy = load(c"vkDestroyIndirectCommandsLayoutEXT")?;
        let reqs = load(c"vkGetGeneratedCommandsMemoryRequirementsEXT")?;
        let execute = load(c"vkCmdExecuteGeneratedCommandsEXT")?;
        // SAFETY: Every pointer came from `vkGetDeviceProcAddr` for the exact Khronos extension entrypoint.
        unsafe {
            Some(Self {
                create_indirect_commands_layout_ext: mem::transmute::<unsafe extern "system" fn(), PfnCreateIndirectCommandsLayoutExt>(
                    create,
                ),
                destroy_indirect_commands_layout_ext: mem::transmute::<unsafe extern "system" fn(), PfnDestroyIndirectCommandsLayoutExt>(
                    destroy,
                ),
                get_generated_commands_memory_requirements_ext: mem::transmute::<
                    unsafe extern "system" fn(),
                    PfnGetGeneratedCommandsMemoryRequirementsExt,
                >(reqs),
                cmd_execute_generated_commands_ext: mem::transmute::<unsafe extern "system" fn(), PfnCmdExecuteGeneratedCommandsExt>(
                    execute,
                ),
            })
        }
    }
}
