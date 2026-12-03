use crate::{GpuContext, VulkanError, context::Device, pipelines::DEPTH_FORMAT};
use ash::{ext, vk};
use octara_render::extensions::{
    ComputePipelineId, GpuMaterialExtension, GpuMeshExtension, MaterialBlend, MaterialId, MeshDispatch, MeshPipelineId, ShaderBinary,
    ShaderEntry,
};
use std::{
    collections::HashMap,
    ffi::CString,
    sync::{Arc, Mutex},
};

#[derive(Default)]
pub(crate) struct Registry {
    compute: Mutex<Option<ComputePrograms>>,
    graphics: Mutex<GraphicsPrograms>,
}

#[derive(Default)]
struct GraphicsPrograms {
    materials: HashMap<MaterialId, MaterialProgram>,
    meshes: HashMap<MeshPipelineId, MeshProgram>,
    states: HashMap<(bool, u32, vk::Format), vk::Pipeline>,
}

struct ComputePrograms {
    device: Arc<Device>,
    pub(super) buffers: vk::DescriptorSetLayout,
    pub(super) layout: vk::PipelineLayout,
    pub(super) pipelines: HashMap<ComputePipelineId, vk::Pipeline>,
}

struct Shader {
    device: Arc<Device>,
    module: vk::ShaderModule,
    entry: CString,
}

struct MaterialProgram {
    fragment: Shader,
    blend: MaterialBlend,
}

struct MeshProgram {
    task: Option<Shader>,
    mesh: Shader,
    fragment: Shader,
    shape: MeshDispatch,
}

pub(super) const BUFFER_LIMIT: u32 = 8;

impl Registry {
    pub(super) fn compute_pipeline(&self, id: ComputePipelineId) -> Option<(vk::Pipeline, vk::PipelineLayout, vk::DescriptorSetLayout)> {
        let entries = self.compute.lock().expect("Vulkan compute extension registry");
        let programs = entries.as_ref()?;
        Some((*programs.pipelines.get(&id)?, programs.layout, programs.buffers))
    }

    pub(super) fn mesh_shape(&self, id: MeshPipelineId) -> Result<MeshDispatch, VulkanError> {
        let graphics = self.graphics.lock().expect("Vulkan graphics extension registry");
        graphics
            .meshes
            .get(&id)
            .map(|program| program.shape)
            .ok_or(VulkanError::Invalid("the scene references an unregistered Vulkan mesh"))
    }

    pub(super) fn graphics_pipeline(
        &self,
        context: &GpuContext,
        format: vk::Format,
        is_mesh: bool,
        id: u32,
    ) -> Result<vk::Pipeline, VulkanError> {
        let mut graphics = self.graphics.lock().expect("Vulkan graphics extension registry");
        let key = (is_mesh, id, format);
        if let Some(&pipeline) = graphics.states.get(&key) {
            return Ok(pipeline);
        }
        let state = if is_mesh {
            let program =
                graphics.meshes.get(&MeshPipelineId(id)).ok_or(VulkanError::Invalid("the scene references an unregistered Vulkan mesh"))?;
            let mut stages = Vec::with_capacity(3);
            if let Some(task) = &program.task {
                stages.push(task.stage(vk::ShaderStageFlags::TASK_EXT));
            }
            stages.push(program.mesh.stage(vk::ShaderStageFlags::MESH_EXT));
            stages.push(program.fragment.stage(vk::ShaderStageFlags::FRAGMENT));
            render_pipeline(context, format, true, MaterialBlend::SourceOver, &stages)?
        } else {
            let fragment = graphics
                .materials
                .get(&MaterialId(id))
                .ok_or(VulkanError::Invalid("the scene references an unregistered Vulkan material"))?;
            let mode = 3u32.to_ne_bytes();
            let entries = [vk::SpecializationMapEntry::default().constant_id(0).size(4)];
            let specialization = vk::SpecializationInfo::default().map_entries(&entries).data(&mode);
            let vertex = vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(context.paged().pipelines.material_vertex())
                .name(c"main")
                .specialization_info(&specialization);
            render_pipeline(context, format, false, fragment.blend, &[vertex, fragment.fragment.stage(vk::ShaderStageFlags::FRAGMENT)])?
        };
        graphics.states.insert(key, state);
        Ok(state)
    }

    pub(crate) fn retire_graphics(&mut self, device: &Device) {
        let graphics = self.graphics.get_mut().expect("Vulkan graphics extension registry");
        for (_, pipeline) in graphics.states.drain() {
            // GpuContext waits for device retirement before the registry is destroyed.
            unsafe { device.raw.destroy_pipeline(pipeline, None) };
        }
    }
}

impl GpuContext {
    /// Registers a precompiled Vulkan compute program with the current scene ABI.
    pub fn register_compute_pipeline(&self, id: ComputePipelineId, entry: ShaderEntry<'_>) -> Result<(), VulkanError> {
        let shader = Shader::new(&self.device, entry)?;
        let mut programs = self.extensions.compute.lock().expect("Vulkan compute registry");
        if programs.is_none() {
            *programs = Some(ComputePrograms::new(self.device.clone())?);
        }
        let programs = programs.as_mut().expect("compute extension registry");
        if programs.pipelines.contains_key(&id) {
            return Err(VulkanError::Invalid("the Vulkan compute pipeline ID is already registered"));
        }
        let create = vk::ComputePipelineCreateInfo::default().layout(programs.layout).stage(shader.stage(vk::ShaderStageFlags::COMPUTE));
        // The entry is precompiled compute code using the public storage-buffer and push-constant layout.
        let state =
            pipeline_result(&self.device, unsafe { self.device.raw.create_compute_pipelines(vk::PipelineCache::null(), &[create], None) })?;
        programs.pipelines.insert(id, state);
        Ok(())
    }

    /// Registers a fragment shader for a material in the window's dynamic-rendering pass.
    pub fn register_material(&self, extension: &dyn GpuMaterialExtension) -> Result<(), VulkanError> {
        let shader = Shader::new(&self.device, extension.fragment())?;
        if let Some(tile) = extension.tile() {
            tile.validate_abi().map_err(|error| VulkanError::Extension(error.to_string()))?;
            return Err(VulkanError::Invalid("Vulkan material extensions use a fragment entry"));
        }
        let mut graphics = self.extensions.graphics.lock().expect("Vulkan graphics extension registry");
        match graphics.materials.entry(extension.id()) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(MaterialProgram { fragment: shader, blend: extension.blend() });
                Ok(())
            }
            std::collections::hash_map::Entry::Occupied(_) => Err(VulkanError::Invalid("the Vulkan material ID is already registered")),
        }
    }

    /// Registers a precompiled mesh pipeline on a device exposing VK_EXT_mesh_shader.
    pub fn register_mesh(&self, extension: &dyn GpuMeshExtension) -> Result<(), VulkanError> {
        let mesh = Shader::new(&self.device, extension.mesh())?;
        let fragment = Shader::new(&self.device, extension.fragment())?;
        let task = extension.object().map(|entry| Shader::new(&self.device, entry)).transpose()?;
        if self.device.mesh_shader.is_none() || (task.is_some() && !self.device.task_shader) {
            return Err(VulkanError::Invalid("the Vulkan device does not support this mesh extension's required stages"));
        }
        let shape = extension.dispatch_shape();
        if shape.threadgroups.contains(&0) {
            return Err(VulkanError::Invalid("Vulkan mesh dispatch dimensions must be positive"));
        }
        let mut graphics = self.extensions.graphics.lock().expect("Vulkan graphics extension registry");
        match graphics.meshes.entry(extension.id()) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(MeshProgram { task, mesh, fragment, shape });
                Ok(())
            }
            std::collections::hash_map::Entry::Occupied(_) => {
                Err(VulkanError::Invalid("the Vulkan mesh pipeline ID is already registered"))
            }
        }
    }
}

impl Shader {
    pub(super) fn new(device: &Arc<Device>, entry: ShaderEntry<'_>) -> Result<Self, VulkanError> {
        entry.validate_abi().map_err(|error| VulkanError::Extension(error.to_string()))?;
        let ShaderBinary::Spirv(code) = entry.binary else {
            return Err(VulkanError::Invalid("Vulkan extensions require precompiled SPIR-V"));
        };
        let entry = CString::new(entry.entry).map_err(|_| VulkanError::Invalid("Vulkan shader entry contains a null byte"))?;
        // The caller provides a precompiled SPIR-V module for this Vulkan device.
        let module = unsafe { device.raw.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(code), None) }?;
        Ok(Self { device: device.clone(), module, entry })
    }

    pub(super) fn stage(&self, flags: vk::ShaderStageFlags) -> vk::PipelineShaderStageCreateInfo<'_> {
        vk::PipelineShaderStageCreateInfo::default().module(self.module).stage(flags).name(&self.entry)
    }
}

impl Drop for Shader {
    fn drop(&mut self) {
        // Vulkan pipelines own the compiled code after creation.
        unsafe { self.device.raw.destroy_shader_module(self.module, None) };
    }
}

impl ComputePrograms {
    fn new(device: Arc<Device>) -> Result<Self, VulkanError> {
        let mut programs =
            Self { device, buffers: vk::DescriptorSetLayout::null(), layout: vk::PipelineLayout::null(), pipelines: HashMap::new() };
        let bindings: Vec<_> = (0..BUFFER_LIMIT)
            .map(|index| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(index)
                    .descriptor_count(1)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .stage_flags(vk::ShaderStageFlags::COMPUTE)
            })
            .collect();
        let flags = [vk::DescriptorBindingFlags::PARTIALLY_BOUND; BUFFER_LIMIT as usize];
        let mut flags = vk::DescriptorSetLayoutBindingFlagsCreateInfo::default().binding_flags(&flags);
        let descriptor = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings).push_next(&mut flags);
        let raw = &programs.device.raw;
        // Descriptor indexing is part of the Vulkan renderer floor.
        programs.buffers = unsafe { raw.create_descriptor_set_layout(&descriptor, None) }?;
        let sets = [programs.buffers];
        let push = [vk::PushConstantRange::default().size(8).stage_flags(vk::ShaderStageFlags::COMPUTE)];
        // This independent layout uses an 8-byte scene pointer and opt-in managed buffers.
        programs.layout = unsafe {
            raw.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&sets).push_constant_ranges(&push), None)
        }?;
        Ok(programs)
    }
}

impl Drop for ComputePrograms {
    fn drop(&mut self) {
        // The app context retires queue work before dropping its extension programs.
        unsafe {
            for &pipeline in self.pipelines.values() {
                self.device.raw.destroy_pipeline(pipeline, None);
            }
            self.device.raw.destroy_pipeline_layout(self.layout, None);
            self.device.raw.destroy_descriptor_set_layout(self.buffers, None);
        }
    }
}

pub(super) fn pipeline_result(
    device: &Device,
    result: Result<Vec<vk::Pipeline>, (Vec<vk::Pipeline>, vk::Result)>,
) -> Result<vk::Pipeline, VulkanError> {
    match result {
        Ok(handles) => Ok(handles[0]),
        Err((handles, error)) => {
            for pipeline in handles {
                // Vulkan can return partial pipeline handles that still need destroying.
                unsafe { device.raw.destroy_pipeline(pipeline, None) };
            }
            Err(error.into())
        }
    }
}

fn render_pipeline(
    context: &GpuContext,
    format: vk::Format,
    mesh: bool,
    blend_mode: MaterialBlend,
    stages: &[vk::PipelineShaderStageCreateInfo<'_>],
) -> Result<vk::Pipeline, VulkanError> {
    let attachment = [format];
    let mut rendering =
        vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&attachment).depth_attachment_format(DEPTH_FORMAT);
    let vertex = vk::PipelineVertexInputStateCreateInfo::default();
    let assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
    let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
    let raster = vk::PipelineRasterizationStateCreateInfo::default().line_width(1.0);
    let sample = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
    let depth = vk::PipelineDepthStencilStateCreateInfo::default().depth_test_enable(true).depth_compare_op(vk::CompareOp::LESS);
    let blend_modes = [vk::PipelineColorBlendAttachmentState::default()
        .color_write_mask(vk::ColorComponentFlags::RGBA)
        .blend_enable(blend_mode == MaterialBlend::SourceOver)
        .src_color_blend_factor(vk::BlendFactor::ONE)
        .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
        .color_blend_op(vk::BlendOp::ADD)
        .src_alpha_blend_factor(vk::BlendFactor::ONE)
        .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
        .alpha_blend_op(vk::BlendOp::ADD)];
    let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_modes);
    let toggles = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
    let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&toggles);
    let mut info = vk::GraphicsPipelineCreateInfo::default()
        .stages(stages)
        .viewport_state(&viewport)
        .rasterization_state(&raster)
        .multisample_state(&sample)
        .depth_stencil_state(&depth)
        .color_blend_state(&blend)
        .dynamic_state(&dynamic)
        .layout(context.paged().pipelines.layout)
        .push_next(&mut rendering);
    if !mesh {
        info = info.vertex_input_state(&vertex).input_assembly_state(&assembly);
    }
    // The extension pipeline shares the scene's dynamic color and Depth16 attachments.
    pipeline_result(&context.device, unsafe { context.device.raw.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None) })
}

pub(crate) fn mesh_features(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    properties: &[vk::ExtensionProperties],
) -> vk::PhysicalDeviceMeshShaderFeaturesEXT<'static> {
    let mut mesh = vk::PhysicalDeviceMeshShaderFeaturesEXT::default();
    if properties.iter().any(|property| property.extension_name_as_c_str() == Ok(ext::mesh_shader::NAME)) {
        let mut features = vk::PhysicalDeviceFeatures2::default().push_next(&mut mesh);
        // The backend queries optional mesh support on the selected physical device.
        unsafe { instance.get_physical_device_features2(physical, &mut features) };
    }
    vk::PhysicalDeviceMeshShaderFeaturesEXT::default().mesh_shader(mesh.mesh_shader != 0).task_shader(mesh.task_shader != 0)
}
