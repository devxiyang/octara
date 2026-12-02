//! Immutable pipeline states and device-global assets.

use crate::{
    MetalError,
    assets::Assets,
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
    pub(crate) alpha: RenderPipeline,
    pub(crate) cutout: RenderPipeline,
}

/// Shared pipeline states, command queue, and asset storage for one Apple GPU.
pub struct GpuContext {
    device: Retained<Device>,
    queue: Retained<Queue>,
    pipelines: [(MTLPixelFormat, PassPipelines); 5],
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

    pub(crate) fn pipelines(&self, format: MTLPixelFormat) -> Result<&PassPipelines, MetalError> {
        self.pipelines
            .iter()
            .find(|(key, _)| *key == format)
            .map(|(_, pipeline)| pipeline)
            .ok_or_else(|| format!("Unsupported Metal display pixel format {format:?}").into())
    }

    fn new(device: Retained<Device>) -> Result<Self, MetalError> {
        let queue = device.newCommandQueue().ok_or("Could not create the Metal command queue")?;
        let library = device
            .newLibraryWithData_error(&DispatchData::from_static_bytes(METALLIB))
            .map_err(|error| format!("Could not open OctaraCore.metallib: {error}"))?;
        let archive = device.newBinaryArchiveWithDescriptor_error(&MTLBinaryArchiveDescriptor::new()).map_err(|error| error.to_string())?;
        let function = |name| library.newFunctionWithName(&NSString::from_str(name)).ok_or_else(|| format!("Missing Metal shader {name}"));
        let opaque_vertex = function("octara_opaque_vertex")?;
        let alpha_vertex = function("octara_alpha_vertex")?;
        let opaque_fragment = function("octara_opaque_fragment")?;
        let cutout_fragment = function("octara_cutout_fragment")?;
        let alpha_fragment = function("octara_alpha_fragment")?;
        let pipeline = |format| {
            let create = |vertex: &ProtocolObject<dyn MTLFunction>, fragment: &ProtocolObject<dyn MTLFunction>, blending| {
                let descriptor = MTLRenderPipelineDescriptor::new();
                descriptor.setVertexFunction(Some(vertex));
                descriptor.setFragmentFunction(Some(fragment));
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
                    opaque: create(&opaque_vertex, &opaque_fragment, false)?,
                    alpha: create(&alpha_vertex, &alpha_fragment, true)?,
                    cutout: create(&opaque_vertex, &cutout_fragment, false)?,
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
        let assets = Mutex::new(Assets::new(&device, queue.clone())?);
        Ok(Self { device, queue, pipelines, opaque_depth, alpha_depth, assets, _archive: Archive { _archive: archive } })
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
