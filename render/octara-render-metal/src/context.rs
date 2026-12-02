//! Immutable pipeline states and device-global assets.

use crate::{
    MetalError,
    assets::Assets,
    compute::SpatialCompute,
    cull::CullCompute,
    target::{Device, Queue},
};
use dispatch2::DispatchData;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::{NSArray, NSProcessInfo, NSString};
use objc2_metal::*;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};

const METALLIB: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/OctaraCore.metallib"));

type RenderPipeline = Retained<ProtocolObject<dyn MTLRenderPipelineState>>;

struct Archive {
    _archive: Retained<ProtocolObject<dyn MTLBinaryArchive>>,
}

// The archive is populated before publishing the context and retained immutably.
unsafe impl Send for Archive {}
unsafe impl Sync for Archive {}

pub(crate) struct PassPipelines {
    pub(crate) opaque: RenderPipeline,
    pub(crate) quad: RenderPipeline,
    pub(crate) shadow: RenderPipeline,
    pub(crate) glyph: RenderPipeline,
    pub(crate) curve: RenderPipeline,
    pub(crate) cutout: RenderPipeline,
}

/// Shared pipeline states, command queue, and asset storage for one Apple GPU.
pub struct GpuContext {
    device: Retained<Device>,
    queue: Retained<Queue>,
    pub(crate) pipelines: [(MTLPixelFormat, PassPipelines); 5],
    pub(crate) spatial_compute: SpatialCompute,
    pub(crate) cull_compute: CullCompute,
    pub(crate) opaque_depth: Retained<ProtocolObject<dyn MTLDepthStencilState>>,
    pub(crate) alpha_depth: Retained<ProtocolObject<dyn MTLDepthStencilState>>,
    pub(crate) assets: Mutex<Assets>,
    _archive: Archive,
}

static DEVICES: Mutex<Option<HashMap<u64, Weak<GpuContext>>>> = Mutex::new(None);

impl GpuContext {
    /// Uses the default Metal device, validating the required hardware and OS at startup.
    pub fn system_default() -> Result<Arc<Self>, MetalError> {
        let device = MTLCreateSystemDefaultDevice().ok_or_else(|| MetalError::unsupported("No Metal device was found"))?;
        Self::for_device(device)
    }

    /// Obtains or creates the shared context for this device.
    pub fn for_device(device: Retained<Device>) -> Result<Arc<Self>, MetalError> {
        validate_device(&device)?;
        let id = device.registryID();
        let mut devices = DEVICES.lock().expect("Metal device registry");
        let devices = devices.get_or_insert_with(HashMap::new);
        if let Some(context) = devices.get(&id).and_then(Weak::upgrade) {
            return Ok(context);
        }
        let context = Arc::new(Self::new(device)?);
        devices.retain(|_, old| old.strong_count() != 0);
        devices.insert(id, Arc::downgrade(&context));
        Ok(context)
    }

    pub fn device(&self) -> &Device {
        &self.device
    }

    pub fn queue(&self) -> &Queue {
        &self.queue
    }

    fn new(device: Retained<Device>) -> Result<Self, MetalError> {
        let queue = device.newCommandQueue().ok_or("Could not create the Metal command queue")?;
        let library = device
            .newLibraryWithData_error(&DispatchData::from_static_bytes(METALLIB))
            .map_err(|error| format!("Could not open OctaraCore.metallib: {error}"))?;
        let archive = device.newBinaryArchiveWithDescriptor_error(&MTLBinaryArchiveDescriptor::new()).map_err(|error| error.to_string())?;
        let function = |name| library.newFunctionWithName(&NSString::from_str(name)).ok_or_else(|| format!("Missing Metal shader {name}"));
        let solid_vertex = function("octara_solid_vertex")?;
        let solid_fragment = function("octara_solid_fragment")?;
        let cutout_vertex = function("octara_cutout_vertex")?;
        let cutout_fragment = function("octara_cutout_fragment")?;
        let quad_vertex = function("octara_quad_vertex")?;
        let quad_fragment = function("octara_quad_fragment")?;
        let shadow_vertex = function("octara_shadow_vertex")?;
        let shadow_fragment = function("octara_shadow_fragment")?;
        let glyph_vertex = function("octara_glyph_vertex")?;
        let glyph_fragment = function("octara_glyph_fragment")?;
        let curve_vertex = function("octara_curve_vertex")?;
        let curve_fragment = function("octara_curve_fragment")?;
        let pipeline = |format| {
            let create = |vertex: &ProtocolObject<dyn MTLFunction>, fragment: &ProtocolObject<dyn MTLFunction>, blending| {
                let descriptor = MTLRenderPipelineDescriptor::new();
                descriptor.setVertexFunction(Some(vertex));
                descriptor.setFragmentFunction(Some(fragment));
                descriptor.setSupportIndirectCommandBuffers(true);
                descriptor.setDepthAttachmentPixelFormat(MTLPixelFormat::Depth16Unorm);
                let attachment = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
                attachment.setPixelFormat(format);
                attachment.setBlendingEnabled(blending);
                attachment.setSourceRGBBlendFactor(MTLBlendFactor::One);
                attachment.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
                attachment.setSourceAlphaBlendFactor(MTLBlendFactor::One);
                attachment.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
                archive.addRenderPipelineFunctionsWithDescriptor_error(&descriptor).map_err(|error| error.to_string())?;
                descriptor.setBinaryArchives(Some(&NSArray::from_slice(&[&*archive])));
                device.newRenderPipelineStateWithDescriptor_error(&descriptor).map_err(|error| error.to_string())
            };
            Ok::<_, MetalError>((
                format,
                PassPipelines {
                    opaque: create(&solid_vertex, &solid_fragment, false)?,
                    quad: create(&quad_vertex, &quad_fragment, true)?,
                    shadow: create(&shadow_vertex, &shadow_fragment, true)?,
                    glyph: create(&glyph_vertex, &glyph_fragment, true)?,
                    curve: create(&curve_vertex, &curve_fragment, true)?,
                    cutout: create(&cutout_vertex, &cutout_fragment, false)?,
                },
            ))
        };
        let pipelines = [
            pipeline(MTLPixelFormat::BGRA8Unorm_sRGB)?,
            pipeline(MTLPixelFormat::RGBA8Unorm_sRGB)?,
            pipeline(MTLPixelFormat::BGRA8Unorm)?,
            pipeline(MTLPixelFormat::RGBA8Unorm)?,
            pipeline(MTLPixelFormat::RGBA16Float)?,
        ];
        let opaque_depth = depth_state(&device, true)?;
        let alpha_depth = depth_state(&device, false)?;
        let mut assets = Assets::new(&device, queue.clone())?;
        for (_, pass) in &pipelines {
            for state in [&pass.opaque, &pass.cutout, &pass.quad, &pass.shadow, &pass.glyph, &pass.curve] {
                assets.resident(ProtocolObject::from_ref(&**state));
            }
        }
        assets.commit();
        let assets = Mutex::new(assets);
        let spatial_compute = SpatialCompute::new(&device, &library)?;
        let cull_compute = CullCompute::new(&device, &library)?;
        Ok(Self {
            device,
            queue,
            pipelines,
            spatial_compute,
            cull_compute,
            opaque_depth,
            alpha_depth,
            assets,
            _archive: Archive { _archive: archive },
        })
    }
}

fn depth_state(device: &Device, writes: bool) -> Result<Retained<ProtocolObject<dyn MTLDepthStencilState>>, MetalError> {
    let desc = MTLDepthStencilDescriptor::new();
    desc.setDepthCompareFunction(MTLCompareFunction::Less);
    desc.setDepthWriteEnabled(writes);
    device.newDepthStencilStateWithDescriptor(&desc).ok_or_else(|| "Could not allocate a Metal depth state".into())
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
