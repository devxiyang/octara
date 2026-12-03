use super::resources::Assets;
use crate::{MetalError, media::display_function, submit::Queue, target::Device};
use dispatch2::DispatchData;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::*;
use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

type Library = Retained<ProtocolObject<dyn MTLLibrary>>;
type Pipeline = Retained<ProtocolObject<dyn MTLRenderPipelineState>>;
type Key = (MTLPixelFormat, Pass, bool);

const LIBRARY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/OctaraFrame.metallib"));

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Pass {
    Draw,
    Group,
    Copy,
    Filter,
    Backdrop,
    PointwiseBackdrop,
    Kawase,
    Atlas,
    Cutout,
    CutoutMask,
    GroupErase,
    GroupMask,
    Custom,
    ClipMask,
}

impl Pass {
    fn shaders(self) -> (&'static str, &'static str, bool) {
        match self {
            Self::Draw => ("octara_frame_vertex", "octara_frame_fragment", true),
            Self::Group => ("octara_frame_fullscreen", "octara_frame_group", false),
            Self::Copy => ("octara_frame_fullscreen", "octara_frame_copy", false),
            Self::Filter => ("octara_frame_fullscreen", "octara_frame_filter", false),
            Self::Backdrop => ("octara_frame_fullscreen", "octara_frame_blur_composite", true),
            Self::PointwiseBackdrop => ("octara_frame_fullscreen", "octara_frame_backdrop_fetch", true),
            Self::Kawase => ("octara_frame_fullscreen", "octara_frame_kawase", false),
            Self::Atlas => ("octara_frame_atlas_vertex", "octara_frame_atlas_fragment", false),
            Self::Cutout | Self::CutoutMask => ("octara_frame_vertex", "octara_frame_cutout", false),
            Self::GroupErase | Self::GroupMask => ("octara_frame_fullscreen", "octara_frame_group_mask", false),
            Self::Custom => ("octara_frame_fullscreen", "octara_frame_custom", false),
            Self::ClipMask => ("octara_frame_fullscreen", "octara_frame_clip_mask", false),
        }
    }
}

pub(crate) struct Pipelines {
    library: Library,
    color: Mutex<HashMap<Key, Pipeline>>,
    pub(super) assets: Assets,
    pub(super) write_depth: Retained<ProtocolObject<dyn MTLDepthStencilState>>,
    pressure: AtomicBool,
}

impl Pipelines {
    pub(crate) fn new(device: &Device, queue: Queue) -> Result<Self, MetalError> {
        let library = device
            .newLibraryWithData_error(&DispatchData::from_static_bytes(LIBRARY))
            .map_err(|error| format!("could not load Metal frame shaders: {error}"))?;
        let assets = Assets::new(device, queue, &library)?;
        let depth = MTLDepthStencilDescriptor::new();
        depth.setDepthCompareFunction(MTLCompareFunction::Always);
        depth.setDepthWriteEnabled(true);
        let write_depth = device.newDepthStencilStateWithDescriptor(&depth).ok_or("could not create Metal cutout depth state")?;
        Ok(Self { library, color: Mutex::default(), assets, write_depth, pressure: AtomicBool::new(false) })
    }

    pub(crate) fn atlas_bytes(&self) -> usize {
        self.assets.atlas_bytes()
    }

    pub(crate) fn set_pressure(&self, pressure: bool, policy: Option<&octara_render::frame::assets::DeviceAssets>) {
        self.pressure.store(pressure, Ordering::Release);
        self.trim_under_pressure(policy);
    }

    pub(super) fn pressure(&self) -> bool {
        self.pressure.load(Ordering::Acquire)
    }

    pub(super) fn trim_under_pressure(&self, policy: Option<&octara_render::frame::assets::DeviceAssets>) {
        if self.pressure() {
            self.assets.trim(policy);
        }
    }

    pub(super) fn get(&self, format: MTLPixelFormat, pass: Pass, display_p3: bool) -> Result<Pipeline, MetalError> {
        let key = (format, pass, display_p3);
        let mut cache = self.color.lock().expect("Metal color pipelines");
        if let Some(pipeline) = cache.get(&key) {
            return Ok(pipeline.clone());
        }
        let function =
            |name: &str| self.library.newFunctionWithName(&NSString::from_str(name)).ok_or_else(|| format!("missing {name} shader"));
        let (vertex, fragment, uses_color_space) = pass.shaders();
        let vertex = function(vertex)?;
        let fragment = if uses_color_space {
            let color = if display_p3 { MTLPixelFormat::RGBA16Float } else { MTLPixelFormat::RGBA8Unorm_sRGB };
            display_function(&self.library, fragment, color)?
        } else {
            function(fragment)?
        };
        let descriptor = MTLRenderPipelineDescriptor::new();
        descriptor.setVertexFunction(Some(&vertex));
        descriptor.setFragmentFunction(Some(&fragment));
        let color = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
        color.setPixelFormat(format);
        if pass == Pass::Cutout {
            descriptor.setDepthAttachmentPixelFormat(MTLPixelFormat::Depth32Float);
        }
        let blend =
            matches!(pass, Pass::Draw | Pass::Group | Pass::Cutout | Pass::CutoutMask | Pass::GroupErase | Pass::GroupMask | Pass::Custom);
        let erase = matches!(pass, Pass::Cutout | Pass::GroupErase);
        let source = if erase { MTLBlendFactor::Zero } else { MTLBlendFactor::One };
        color.setBlendingEnabled(blend || pass == Pass::ClipMask);
        if pass == Pass::ClipMask {
            color.setRgbBlendOperation(MTLBlendOperation::Min);
            color.setAlphaBlendOperation(MTLBlendOperation::Min);
        }
        color.setSourceRGBBlendFactor(source);
        color.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
        color.setSourceAlphaBlendFactor(source);
        color.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
        let pipeline = self.library.device().newRenderPipelineStateWithDescriptor_error(&descriptor).map_err(|error| error.to_string())?;
        cache.insert(key, pipeline.clone());
        Ok(pipeline)
    }
}
