use crate::{
    GpuContext, MetalError,
    target::{Device, Library},
};
use dispatch2::DispatchData;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::*;
use octara_render::abi::{EXTENSION_MESH, EXTENSION_TILE};
use octara_render::extensions::{
    ComputePipelineId, GpuMaterialExtension, GpuMeshExtension, MaterialBlend, MaterialId, MeshDispatch, MeshPipelineId, ShaderBinary,
    ShaderEntry,
};
use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

pub(super) type RenderPipeline = Retained<ProtocolObject<dyn MTLRenderPipelineState>>;
pub(super) type ComputePipeline = Retained<ProtocolObject<dyn MTLComputePipelineState>>;

const MATERIAL_LIMIT: usize = 64;

pub(crate) struct Registry {
    material_vertex: Retained<ProtocolObject<dyn MTLFunction>>,
    pub(super) compute: Mutex<HashMap<ComputePipelineId, ComputePipeline>>,
    pub(super) materials: Mutex<HashMap<MaterialId, Material>>,
    pub(super) meshes: Mutex<HashMap<MeshPipelineId, Mesh>>,
    material_generation: AtomicU64,
}

type ByFormat<T> = Vec<(MTLPixelFormat, T)>;

pub(super) struct Material {
    pub(super) slot: usize,
    render: ByFormat<RenderPipeline>,
    pub(super) tile: ByFormat<RenderPipeline>,
}

pub(super) struct Mesh {
    pub(super) dispatch: MeshDispatch,
    pub(super) render: ByFormat<RenderPipeline>,
    pub(super) has_object: bool,
}

impl Registry {
    pub(crate) fn new(library: &Library) -> Result<Self, MetalError> {
        let material_vertex = library
            .newFunctionWithName(&NSString::from_str("octara_extension_vertex"))
            .ok_or("Could not load the Metal extension vertex function")?;
        Ok(Self {
            material_vertex,
            compute: Mutex::default(),
            materials: Mutex::default(),
            meshes: Mutex::default(),
            material_generation: AtomicU64::new(0),
        })
    }

    pub(crate) fn material_slots(&self, format: MTLPixelFormat) -> impl Iterator<Item = (usize, RenderPipeline)> {
        self.materials
            .lock()
            .expect("Metal material registry")
            .values()
            .filter_map(|material| for_format(&material.render, format).map(|pipeline| (material.slot, pipeline.clone())))
            .collect::<Vec<_>>()
            .into_iter()
    }

    pub(crate) fn material_generation(&self) -> u64 {
        self.material_generation.load(Ordering::Acquire)
    }

    pub(crate) fn validate_instance(&self, id: u32, flags: u32) -> Result<(), MetalError> {
        if flags & EXTENSION_MESH != 0 {
            let meshes = self.meshes.lock().expect("Metal mesh registry");
            if !meshes.contains_key(&MeshPipelineId(id)) {
                return Err("The GPU scene references an unregistered Metal mesh".into());
            }
        } else {
            let materials = self.materials.lock().expect("Metal material registry");
            let material = materials.get(&MaterialId(id)).ok_or("The GPU scene references an unregistered Metal material")?;
            if flags & EXTENSION_TILE != 0 && material.tile.is_empty() {
                return Err("The Metal material did not register a tile function".into());
            }
        }
        Ok(())
    }
}

pub(super) fn for_format<T>(items: &[(MTLPixelFormat, T)], format: MTLPixelFormat) -> Option<&T> {
    items.iter().find_map(|(candidate, value)| (*candidate == format).then_some(value))
}

impl GpuContext {
    /// Registers a precompiled compute function for use by the window's compute hooks.
    pub fn register_compute_pipeline(&self, id: ComputePipelineId, shader: ShaderEntry<'_>) -> Result<(), MetalError> {
        let function = function(self.device(), shader)?;
        let mut programs = self.legacy().extensions.compute.lock().expect("Metal compute extension registry");
        if programs.contains_key(&id) {
            return Err("The Metal compute pipeline ID is already registered".into());
        }
        let state = self.device().newComputePipelineStateWithFunction_error(&function).map_err(|error| error.to_string())?;
        programs.insert(id, state);
        Ok(())
    }

    /// Registers a precompiled fragment and optional tile function for all supported window formats.
    pub fn register_material(&self, extension: &dyn GpuMaterialExtension) -> Result<(), MetalError> {
        let fragment = function(self.device(), extension.fragment())?;
        let tile_function = extension.tile().map(|entry| function(self.device(), entry)).transpose()?;
        let mut materials = self.legacy().extensions.materials.lock().expect("Metal material registry");
        if materials.contains_key(&extension.id()) {
            return Err("The Metal material ID is already registered".into());
        }
        let slot = extension.id().0 as usize;
        if slot >= MATERIAL_LIMIT {
            return Err("The Metal material registry is full".into());
        }
        let mut material = Material { slot, render: Vec::new(), tile: Vec::new() };
        for &(format, _) in &self.legacy().pipelines {
            let desc = MTLRenderPipelineDescriptor::new();
            desc.setVertexFunction(Some(&self.legacy().extensions.material_vertex));
            desc.setFragmentFunction(Some(&fragment));
            desc.setSupportIndirectCommandBuffers(true);
            desc.setDepthAttachmentPixelFormat(MTLPixelFormat::Depth16Unorm);
            let attachment = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
            blend_attachment(&attachment, format, extension.blend());
            let state = self.device().newRenderPipelineStateWithDescriptor_error(&desc).map_err(|error| error.to_string())?;
            material.render.push((format, state));
            if let Some(tile_function) = &tile_function {
                let desc = MTLTileRenderPipelineDescriptor::new();
                // The compiled function supplies the imageblock argument layout.
                unsafe { desc.setTileFunction(tile_function) };
                desc.setThreadgroupSizeMatchesTileSize(true);
                unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) }.setPixelFormat(format);
                let tile = self
                    .device()
                    .newRenderPipelineStateWithTileDescriptor_options_reflection_error(&desc, MTLPipelineOption::empty(), None)
                    .map_err(|error| error.to_string())?;
                material.tile.push((format, tile));
            }
        }
        let mut assets = self.legacy().assets.lock().expect("Metal assets");
        for (_, pipeline) in material.render.iter().chain(&material.tile) {
            assets.resident(ProtocolObject::from_ref(&**pipeline));
        }
        assets.commit()?;
        materials.insert(extension.id(), material);
        self.legacy().extensions.material_generation.fetch_add(1, Ordering::Release);
        Ok(())
    }

    /// Registers object, mesh, and fragment functions for direct draws on Apple7 and newer GPUs.
    pub fn register_mesh(&self, extension: &dyn GpuMeshExtension) -> Result<(), MetalError> {
        let object = extension.object().map(|entry| function(self.device(), entry)).transpose()?;
        let mesh = function(self.device(), extension.mesh())?;
        let fragment = function(self.device(), extension.fragment())?;
        let dispatch = extension.dispatch_shape();
        if dispatch.threadgroups.contains(&0)
            || (object.is_some() && dispatch.object_threads.contains(&0))
            || dispatch.mesh_threads.contains(&0)
        {
            return Err("The Metal mesh dispatch dimensions must be positive".into());
        }
        let mut meshes = self.legacy().extensions.meshes.lock().expect("Metal mesh registry");
        if meshes.contains_key(&extension.id()) {
            return Err("The Metal mesh pipeline ID is already registered".into());
        }
        let mut render = Vec::new();
        for &(format, _) in &self.legacy().pipelines {
            let desc = MTLMeshRenderPipelineDescriptor::new();
            // The offline compiler validates the object payload and linked mesh/fragment types.
            unsafe {
                desc.setObjectFunction(object.as_deref());
                desc.setMeshFunction(Some(&mesh));
                desc.setFragmentFunction(Some(&fragment));
            }
            desc.setDepthAttachmentPixelFormat(MTLPixelFormat::Depth16Unorm);
            let attachment = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
            blend_attachment(&attachment, format, MaterialBlend::SourceOver);
            let state = self
                .device()
                .newRenderPipelineStateWithMeshDescriptor_options_reflection_error(&desc, MTLPipelineOption::empty(), None)
                .map_err(|error| error.to_string())?;
            render.push((format, state));
        }
        meshes.insert(extension.id(), Mesh { dispatch, render, has_object: object.is_some() });
        Ok(())
    }
}

fn blend_attachment(attachment: &MTLRenderPipelineColorAttachmentDescriptor, format: MTLPixelFormat, blend: MaterialBlend) {
    attachment.setPixelFormat(format);
    attachment.setBlendingEnabled(blend == MaterialBlend::SourceOver);
    attachment.setSourceRGBBlendFactor(MTLBlendFactor::One);
    attachment.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
    attachment.setSourceAlphaBlendFactor(MTLBlendFactor::One);
    attachment.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
}

fn function(device: &Device, entry: ShaderEntry<'_>) -> Result<Retained<ProtocolObject<dyn MTLFunction>>, MetalError> {
    entry.validate_abi().map_err(|error| error.to_string())?;
    let ShaderBinary::MetalLibrary(bytes) = entry.binary else {
        return Err("Metal extensions require a precompiled Metal library".into());
    };
    let library = device.newLibraryWithData_error(&DispatchData::from_bytes(bytes)).map_err(|error| error.to_string())?;
    library
        .newFunctionWithName(&NSString::from_str(entry.entry))
        .ok_or_else(|| format!("The Metal extension library has no function named {}", entry.entry).into())
}
