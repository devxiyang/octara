//! Immutable pipeline states and device-global assets.

use crate::{
    MetalError,
    assets::Assets,
    compute::SpatialCompute,
    cull::CullCompute,
    direct::Pipelines,
    effects::{EffectPipelines, Kawase},
    glyphs::GlyphStage,
    media::ImageReadiness,
    residency::SharedResidency,
    submit::{Queue, SubmitBackend, SubmitResult, metal3::Metal3Frame, metal4::Metal4Window},
    target::Device,
};
use dispatch2::DispatchData;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::{NSArray, NSProcessInfo, NSString};
use objc2_metal::*;
use octara_render::frame::assets::DeviceAssets;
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
    pub(crate) effects: EffectPipelines,
}

/// Shared pipeline states, command queue, and asset storage for one Apple GPU.
pub struct GpuContext {
    device: Retained<Device>,
    pub(crate) queue: Queue,
    legacy: Option<LegacyContext>,
    frame: Mutex<Option<Arc<Pipelines>>>,
    frame_assets: Mutex<Option<DeviceAssets>>,
    pub(crate) frame_submissions: Mutex<u64>,
}

pub(crate) struct LegacyContext {
    pub(crate) pipelines: [(MTLPixelFormat, PassPipelines); 5],
    pub(crate) spatial_compute: SpatialCompute,
    pub(crate) cull_compute: CullCompute,
    pub(crate) kawase: Kawase,
    pub(crate) glyphs: GlyphStage,
    pub(crate) opaque_depth: Retained<ProtocolObject<dyn MTLDepthStencilState>>,
    pub(crate) alpha_depth: Retained<ProtocolObject<dyn MTLDepthStencilState>>,
    pub(crate) assets: Mutex<Assets>,
    pub(crate) asset_residency: SharedResidency,
    pub(crate) image_readiness: Option<Arc<ImageReadiness>>,
    pub(crate) extensions: crate::extensions::Registry,
    _archive: Archive,
}

type ContextKey = (u64, SubmitBackend, bool);
static DEVICES: Mutex<Option<HashMap<ContextKey, Weak<GpuContext>>>> = Mutex::new(None);

impl GpuContext {
    /// Uses the default Metal device, validating the required hardware and OS at startup.
    pub fn system_default() -> Result<Arc<Self>, MetalError> {
        Self::system_default_with_backend(SubmitBackend::preferred())
    }

    /// Uses the default device with an explicit submission backend.
    pub fn system_default_with_backend(backend: SubmitBackend) -> Result<Arc<Self>, MetalError> {
        let device = MTLCreateSystemDefaultDevice().ok_or_else(|| MetalError::unsupported("No Metal device was found"))?;
        Self::shared_context(device, backend, true, None)
    }

    /// Obtains or creates the shared context for this device.
    pub fn for_device(device: Retained<Device>) -> Result<Arc<Self>, MetalError> {
        Self::shared_context(device, SubmitBackend::preferred(), true, None)
    }

    /// Replaces a lost command queue while preserving the device that owns mapped scene pages.
    pub fn renew_default(self: &Arc<Self>) -> Result<Arc<Self>, MetalError> {
        let device = MTLCreateSystemDefaultDevice().ok_or_else(|| MetalError::unsupported("No Metal device was found"))?;
        if device.registryID() != self.device.registryID() {
            return Err(MetalError::unsupported("The default Metal device changed while native scene pages were mapped"));
        }
        Self::shared_context(self.device.clone(), self.submit_backend(), true, Some(self))
    }

    /// Uses the default Apple GPU without initializing the paged scene renderer.
    pub fn system_default_frame() -> Result<Arc<Self>, MetalError> {
        Self::system_default_frame_with_backend(SubmitBackend::preferred())
    }

    pub fn system_default_frame_with_backend(backend: SubmitBackend) -> Result<Arc<Self>, MetalError> {
        let device = MTLCreateSystemDefaultDevice().ok_or_else(|| MetalError::unsupported("No Metal device was found"))?;
        Self::shared_context(device, backend, false, None)
    }

    pub fn renew_default_frame(self: &Arc<Self>) -> Result<Arc<Self>, MetalError> {
        let device = MTLCreateSystemDefaultDevice().ok_or_else(|| MetalError::unsupported("No Metal device was found"))?;
        Self::shared_context(device, self.submit_backend(), false, Some(self))
    }

    fn shared_context(
        device: Retained<Device>,
        backend: SubmitBackend,
        legacy: bool,
        retired: Option<&Arc<Self>>,
    ) -> Result<Arc<Self>, MetalError> {
        validate_device(&device)?;
        if backend == SubmitBackend::Metal4 && !SubmitBackend::metal4_available() {
            return Err(MetalError::unsupported("Metal 4 requires macOS 26 or iOS 26"));
        }
        let id = (device.registryID(), backend, legacy);
        let mut devices = DEVICES.lock().expect("Metal device registry");
        let devices = devices.get_or_insert_with(HashMap::new);
        if let Some(context) = devices.get(&id).and_then(Weak::upgrade)
            && retired.is_none_or(|retired| !Arc::ptr_eq(retired, &context))
        {
            return Ok(context);
        }
        let queue = Queue::new(&device, backend)?;
        let legacy = legacy.then(|| LegacyContext::new(&device, &queue)).transpose()?;
        let context = Arc::new(Self {
            device,
            queue,
            legacy,
            frame: Mutex::new(None),
            frame_assets: Mutex::default(),
            frame_submissions: Mutex::new(0),
        });
        devices.retain(|_, old| old.strong_count() != 0);
        devices.insert(id, Arc::downgrade(&context));
        Ok(context)
    }

    pub fn device(&self) -> &Device {
        &self.device
    }

    pub(crate) fn owned_device(&self) -> Retained<Device> {
        self.device.clone()
    }

    pub fn submit_backend(&self) -> SubmitBackend {
        self.queue.backend()
    }

    /// Identifies this context's frame submission queue.
    pub fn submit_queue_id(&self) -> usize {
        self.queue.identity()
    }

    pub(crate) fn drain_queue(&self) -> Result<(), MetalError> {
        self.queue.drain()
    }

    /// Allows the atlas to become volatile once the device's glyph readers retire.
    pub fn set_glyph_memory_pressure(&self, pressure: octara_core::model::memory::MemoryPressure) {
        let policy = self.frame_assets.lock().expect("Metal frame assets").clone();
        if let Some(assets) = &policy {
            assets.set_memory_pressure(pressure);
        }
        if let Some(pipelines) = self.frame.lock().expect("Metal frame pipelines").as_ref() {
            pipelines.set_pressure(pressure != octara_core::model::memory::MemoryPressure::Normal, policy.as_ref());
        }
        if let Some(legacy) = &self.legacy {
            legacy.glyphs.set_memory_pressure(pressure);
        }
    }

    /// Maximum resident glyph-coverage storage for this device.
    pub fn glyph_atlas_bytes(&self) -> usize {
        if let Some(legacy) = &self.legacy {
            legacy.glyphs.atlas_bytes()
        } else {
            self.frame.lock().expect("Metal frame pipelines").as_ref().map_or(0, |pipelines| pipelines.atlas_bytes())
        }
    }

    /// Reclaim unused images and shared heap blocks after their readers retire.
    pub fn trim_unused_images(&self) {
        if let Some(legacy) = &self.legacy {
            legacy.assets.lock().expect("Metal assets").trim();
        }
    }

    pub(crate) fn legacy(&self) -> &LegacyContext {
        self.legacy.as_ref().expect("this operation requires a paged Metal context")
    }

    /// CPU reservations shared by all direct frame sessions for this queue generation.
    pub fn frame_assets(&self, generation: u64) -> DeviceAssets {
        let mut slot = self.frame_assets.lock().expect("Metal frame assets");
        let assets = slot.get_or_insert_with(|| DeviceAssets::new(generation, 16));
        assets.replace_device(generation);
        assets.clone()
    }

    pub(crate) fn frame_asset_policy(&self) -> Option<DeviceAssets> {
        self.frame_assets.lock().expect("Metal frame assets").clone()
    }

    pub(crate) fn frame_pipelines(&self) -> Result<Arc<Pipelines>, MetalError> {
        let mut frame = self.frame.lock().expect("Metal frame pipelines");
        if let Some(pipelines) = &*frame {
            return Ok(pipelines.clone());
        }
        let pipelines = Arc::new(Pipelines::new(&self.device, self.queue.clone())?);
        *frame = Some(pipelines.clone());
        Ok(pipelines)
    }
}

impl LegacyContext {
    fn new(device: &Device, queue: &Queue) -> Result<Self, MetalError> {
        let library = device
            .newLibraryWithData_error(&DispatchData::from_static_bytes(METALLIB))
            .map_err(|error| format!("Could not open OctaraCore.metallib: {error}"))?;
        let archive = device.newBinaryArchiveWithDescriptor_error(&MTLBinaryArchiveDescriptor::new()).map_err(|error| error.to_string())?;
        let function = |name| library.newFunctionWithName(&NSString::from_str(name)).ok_or_else(|| format!("Missing Metal shader {name}"));
        let solid_vertex = function("octara_solid_vertex")?;
        let cutout_vertex = function("octara_cutout_vertex")?;
        let cutout_fragment = function("octara_cutout_fragment")?;
        let quad_vertex = function("octara_quad_vertex")?;
        let shadow_vertex = function("octara_shadow_vertex")?;
        let glyph_vertex = function("octara_glyph_vertex")?;
        let curve_vertex = function("octara_curve_vertex")?;
        let pipeline = |format| {
            let display = |name| crate::media::display_function(&library, name, format);
            let solid_fragment = display("octara_solid_fragment")?;
            let quad_fragment = display("octara_quad_fragment")?;
            let shadow_fragment = display("octara_shadow_fragment")?;
            let glyph_fragment = display("octara_glyph_fragment")?;
            let curve_fragment = display("octara_curve_fragment")?;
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
                archive
                    .addRenderPipelineFunctionsWithDescriptor_error(&descriptor)
                    .map_err(|error| format!("Archiving Metal pipeline {} for {format:?}: {error}", fragment.name()))?;
                descriptor.setBinaryArchives(Some(&NSArray::from_slice(&[&*archive])));
                device
                    .newRenderPipelineStateWithDescriptor_error(&descriptor)
                    .map_err(|error| format!("Creating Metal pipeline {} for {format:?}: {error}", fragment.name()))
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
                    effects: EffectPipelines::new(device, &library, &archive, format)?,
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
        let opaque_depth = depth_state(device, true)?;
        let alpha_depth = depth_state(device, false)?;
        let mut assets = Assets::new(device, queue.clone(), &library)?;
        for (_, pass) in &pipelines {
            for state in [&pass.opaque, &pass.cutout, &pass.quad, &pass.shadow, &pass.glyph, &pass.curve] {
                assets.resident(ProtocolObject::from_ref(&**state));
            }
            assets.resident(ProtocolObject::from_ref(&*pass.effects.backdrop));
            assets.resident(ProtocolObject::from_ref(&*pass.effects.ordered_cutout));
        }
        assets.commit()?;
        let asset_residency = SharedResidency::new(assets.residency_set());
        let image_readiness = assets.image_readiness();
        let assets = Mutex::new(assets);
        let spatial_compute = SpatialCompute::new(device, &library)?;
        let cull_compute = CullCompute::new(device, &library)?;
        let kawase = Kawase::new(device, &library)?;
        let glyphs = GlyphStage::new(device, &library)?;
        match queue {
            Queue::Metal4(queue) => {
                let bootstrap = Metal4Window::new(device)?;
                let frame = bootstrap.begin(queue)?;
                glyphs.initialize(&frame)?;
                let prepared = frame.finish()?;
                prepared.submit(None, false, None::<fn(SubmitResult)>)?;
                prepared.wait()?;
            }
            Queue::Metal3(queue) => {
                let frame = Metal3Frame::new(queue)?;
                glyphs.initialize(&frame)?;
                let prepared = frame.finish()?;
                prepared.submit(None, false, None::<fn(SubmitResult)>)?;
                prepared.wait()?;
            }
        }
        let extensions = crate::extensions::Registry::new(&library)?;
        Ok(Self {
            pipelines,
            spatial_compute,
            cull_compute,
            kawase,
            glyphs,
            opaque_depth,
            alpha_depth,
            assets,
            asset_residency,
            image_readiness,
            extensions,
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
