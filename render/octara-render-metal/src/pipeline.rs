//! Native Metal pipeline states shared by the frame and output passes.

mod archive;
mod hollow;

use super::{
    shader_source::CORE_SOURCE,
    target::{Device, WORKING_FORMAT},
};
use archive::BinaryArchive;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::{NSBundle, NSString};
use objc2_metal::*;
use octara_model::capture::PaintFallback;
use octara_model::custom::ShaderMaterial;
use octara_render::RenderOptFlags;
use std::{collections::HashMap, path::Path};

const SHARED_SOURCE: &str = include_str!("shaders/shared.metal");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pipeline {
    Quad,
    QuadCore,
    Cutout,
    Glyph,
    Shadow,
    Image,
    ImageCore,
    Layer,
    ProjectedLayer,
    External,
    CustomPass,
    Clear,
    Resolve,
    Crossfade,
    GlassPixel,
    GlassBlur,
    GlassFused,
    GlassDown,
    GlassUp,
    DepthReset,
}

type State = Retained<ProtocolObject<dyn MTLRenderPipelineState>>;
type Library = Retained<ProtocolObject<dyn MTLLibrary>>;
type PipelineKey = (Pipeline, MTLPixelFormat, MTLPixelFormat);
type MaterialKey = (ShaderMaterial, MTLPixelFormat, MTLPixelFormat);
type FormatStates = [Option<State>; 5 * 3];

fn format_slot(color: MTLPixelFormat, depth: MTLPixelFormat) -> Option<usize> {
    let color = match color {
        MTLPixelFormat::BGRA8Unorm_sRGB => 0,
        MTLPixelFormat::RGBA8Unorm_sRGB => 1,
        MTLPixelFormat::BGRA8Unorm => 2,
        MTLPixelFormat::RGBA8Unorm => 3,
        WORKING_FORMAT => 4,
        _ => return None,
    };
    let depth = match depth {
        MTLPixelFormat::Invalid => 0,
        MTLPixelFormat::Depth16Unorm => 1,
        MTLPixelFormat::Depth32Float => 2,
        _ => return None,
    };
    Some(color * 3 + depth)
}

const DRAW_PIPELINES: [Pipeline; 16] = [
    Pipeline::Quad,
    Pipeline::QuadCore,
    Pipeline::Cutout,
    Pipeline::Glyph,
    Pipeline::Shadow,
    Pipeline::Image,
    Pipeline::ImageCore,
    Pipeline::Layer,
    Pipeline::ProjectedLayer,
    Pipeline::External,
    Pipeline::CustomPass,
    Pipeline::Clear,
    Pipeline::GlassPixel,
    Pipeline::GlassBlur,
    Pipeline::GlassFused,
    Pipeline::DepthReset,
];

pub(crate) struct Pipelines {
    library: Library,
    states: [FormatStates; Pipeline::COUNT],
    pub(crate) hollow: hollow::HollowPipelines,
    pub(crate) backdrops: super::shader_backdrop::BackdropPipelines,
    materials: HashMap<MaterialKey, Result<State, PaintFallback>>,
    material_libraries: HashMap<ShaderMaterial, Result<Library, PaintFallback>>,
    pub(crate) core: Retained<ProtocolObject<dyn MTLDepthStencilState>>,
    pub(crate) blend: Retained<ProtocolObject<dyn MTLDepthStencilState>>,
    pub(crate) always: Retained<ProtocolObject<dyn MTLDepthStencilState>>,
    pub(crate) reset_depth: Retained<ProtocolObject<dyn MTLDepthStencilState>>,
    pub(crate) sampler: Retained<ProtocolObject<dyn MTLSamplerState>>,
}

impl Pipelines {
    pub(crate) fn new(device: &ProtocolObject<dyn MTLDevice>, optimizations: RenderOptFlags) -> Result<Self, String> {
        let source = CORE_SOURCE;
        let mut pipelines = Self::new_unwarmed(device, source, optimizations)?;
        pipelines.prewarm(device, archive::cache_path(device, source).as_deref());
        Ok(pipelines)
    }

    fn new_unwarmed(device: &Device, source: &str, optimizations: RenderOptFlags) -> Result<Self, String> {
        let library = match bundled_core_library(device) {
            Some(library) => library,
            None => compile_library(device, source)?,
        };
        let depth = |comparison, writes| {
            let desc = MTLDepthStencilDescriptor::new();
            desc.setDepthCompareFunction(comparison);
            desc.setDepthWriteEnabled(writes);
            device.newDepthStencilStateWithDescriptor(&desc).ok_or("Could not create an Octara Metal depth state")
        };

        let desc = MTLSamplerDescriptor::new();
        desc.setMinFilter(MTLSamplerMinMagFilter::Linear);
        desc.setMagFilter(MTLSamplerMinMagFilter::Linear);
        desc.setMipFilter(MTLSamplerMipFilter::Linear);
        desc.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
        desc.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
        let sampler = device.newSamplerStateWithDescriptor(&desc).ok_or("Could not create the Octara Metal sampler")?;

        Ok(Self {
            hollow: if optimizations.contains(RenderOptFlags::HOLLOW_MESH_SHADERS) {
                hollow::HollowPipelines::new(device, &library)
            } else {
                hollow::HollowPipelines::default()
            },
            library,
            states: std::array::from_fn(|_| FormatStates::default()),
            backdrops: super::shader_backdrop::BackdropPipelines::default(),
            materials: HashMap::new(),
            material_libraries: HashMap::new(),
            core: depth(MTLCompareFunction::Greater, true)?,
            blend: depth(MTLCompareFunction::GreaterEqual, false)?,
            always: depth(MTLCompareFunction::Always, false)?,
            reset_depth: depth(MTLCompareFunction::Always, true)?,
            sampler,
        })
    }

    // Return the number of strict hits from the on-disk archive for startup measurements.
    fn prewarm(&mut self, device: &Device, archive_path: Option<&Path>) -> usize {
        let archive = archive_path.and_then(|path| BinaryArchive::load(device, path));
        let mut disk_hits = 0;
        let mut descriptors = Vec::new();
        let mut complete = true;
        for (kind, color, depth) in core_variants() {
            let (vertex, fragment, blend) = kind.functions();
            let Ok(descriptor) = render_descriptor(&self.library, vertex, fragment, color, depth, blend) else {
                complete = false;
                continue;
            };
            let state = if let Some(state) = archive.as_ref().and_then(|archive| archive.lookup(device, &descriptor)) {
                disk_hits += 1;
                state
            } else {
                // A failed lookup leaves the descriptor detached for normal compilation.
                // If Metal still cannot create the state, get() tries again on first use.
                let Ok(state) = create_render_pipeline(device, &descriptor, fragment) else {
                    complete = false;
                    continue;
                };
                state
            };
            let slot = format_slot(color, depth).expect("built-in Metal pipeline formats");
            self.states[kind as usize][slot] = Some(state);
            if archive_path.is_some() {
                descriptors.push(descriptor);
            }
        }
        if complete
            && disk_hits < descriptors.len()
            && let Some(path) = archive_path
        {
            // Cache I/O is best effort. The in-memory pipeline states are already usable.
            let _ = archive::save(device, path, &descriptors);
        }
        disk_hits
    }

    pub(crate) fn get(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        kind: Pipeline,
        color: MTLPixelFormat,
        depth: MTLPixelFormat,
    ) -> Result<&ProtocolObject<dyn MTLRenderPipelineState>, String> {
        let slot = format_slot(color, depth).ok_or("Unsupported built-in Metal pipeline formats")?;
        let state = &mut self.states[kind as usize][slot];
        if state.is_none() {
            let (vertex, fragment, blend) = kind.functions();
            *state = Some(render_pipeline(device, &self.library, vertex, fragment, color, depth, blend)?);
        }
        Ok(state.as_deref().expect("prepared built-in Metal pipeline"))
    }

    pub(crate) fn prepare_material(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        material: &ShaderMaterial,
        color: MTLPixelFormat,
        depth: MTLPixelFormat,
    ) -> Result<ShaderMaterial, PaintFallback> {
        material.prepare_patch(|candidate| {
            self.prepare_material_pipeline(device, candidate, color, depth)?;
            Ok(candidate.retain())
        })
    }

    fn prepare_material_pipeline(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        material: &ShaderMaterial,
        color: MTLPixelFormat,
        depth: MTLPixelFormat,
    ) -> Result<(), PaintFallback> {
        self.materials
            .entry((material.retain(), color, depth))
            .or_insert_with(|| {
                let library = self.material_libraries.entry(material.retain()).or_insert_with(|| material_library(device, material));
                let library = library.as_ref().map_err(|reason| *reason)?;
                let descriptor = render_descriptor(library, "draw_vertex", "material_fragment", color, depth, Blend::Over)
                    .map_err(|_| PaintFallback::PreparationFailed)?;
                if material.is_live_patch() {
                    return create_render_pipeline(device, &descriptor, "material_fragment").map_err(|_| PaintFallback::PreparationFailed);
                }
                let author = material.metal_source().ok_or(PaintFallback::UnsupportedProgram)?;
                let archive_key = format!("{SHARED_SOURCE}\n{MATERIAL_FRAGMENT}\n{author}\nmaterial:{}:{}", color.0, depth.0);
                archived_render_pipeline(device, &descriptor, "material_fragment", &archive_key)
                    .map_err(|_| PaintFallback::PreparationFailed)
            })
            .as_ref()
            .map(|_| ())
            .map_err(|reason| *reason)
    }

    pub(crate) fn material_state(
        &self,
        material: &ShaderMaterial,
        color: MTLPixelFormat,
        depth: MTLPixelFormat,
    ) -> &ProtocolObject<dyn MTLRenderPipelineState> {
        self.materials[&(material.retain(), color, depth)].as_ref().expect("prepared author material")
    }

    pub(crate) fn state(
        &self,
        kind: Pipeline,
        color: MTLPixelFormat,
        depth: MTLPixelFormat,
    ) -> &ProtocolObject<dyn MTLRenderPipelineState> {
        let slot = format_slot(color, depth).expect("built-in Metal pipeline formats");
        self.states[kind as usize][slot].as_deref().expect("prepared built-in Metal pipeline")
    }
}

fn bundled_core_library(device: &Device) -> Option<Library> {
    let name = option_env!("OCTARA_CORE_METAL_LIBRARY")?;
    let url =
        NSBundle::mainBundle().URLForResource_withExtension(Some(&NSString::from_str(name)), Some(&NSString::from_str("metallib")))?;
    device.newLibraryWithURL_error(&url).ok()
}

fn core_variants() -> impl Iterator<Item = PipelineKey> {
    let supports_depth16 = !cfg!(target_abi = "sim");
    let depths = [MTLPixelFormat::Invalid, MTLPixelFormat::Depth32Float, MTLPixelFormat::Depth16Unorm];
    [MTLPixelFormat::BGRA8Unorm_sRGB, WORKING_FORMAT]
        .into_iter()
        .flat_map(move |color| {
            depths
                .into_iter()
                .take(if supports_depth16 { 3 } else { 2 })
                .flat_map(move |depth| {
                    DRAW_PIPELINES
                        .into_iter()
                        // Depthless spatial passes preserve painter order and never emit opaque cores.
                        .filter(move |kind| {
                            depth != MTLPixelFormat::Invalid
                                || !matches!(kind, Pipeline::QuadCore | Pipeline::ImageCore | Pipeline::DepthReset)
                        })
                        .map(move |kind| (kind, color, depth))
                })
                .chain(std::iter::once((Pipeline::Resolve, color, MTLPixelFormat::Invalid)))
        })
        .chain(std::iter::once((Pipeline::Crossfade, WORKING_FORMAT, MTLPixelFormat::Invalid)))
        .chain([Pipeline::GlassDown, Pipeline::GlassUp].map(|kind| (kind, WORKING_FORMAT, MTLPixelFormat::Invalid)))
}

impl Pipeline {
    const COUNT: usize = Self::DepthReset as usize + 1;

    fn functions(self) -> (&'static str, &'static str, Blend) {
        use Pipeline::*;
        match self {
            Quad => ("draw_vertex", "quad_fragment", Blend::Over),
            QuadCore => ("draw_core_vertex", "quad_core_fragment", Blend::Replace),
            Cutout => ("draw_vertex", "quad_fragment", Blend::Cutout),
            Glyph => ("glyph_vertex", "glyph_fragment", Blend::Over),
            Shadow => ("draw_vertex", "shadow_fragment", Blend::Over),
            Image => ("draw_vertex", "image_fragment", Blend::Over),
            ImageCore => ("draw_core_vertex", "image_core_fragment", Blend::Replace),
            Layer => ("draw_vertex", "layer_fragment", Blend::Over),
            ProjectedLayer => ("projected_layer_vertex", "projected_layer_fragment", Blend::Over),
            External => ("draw_vertex", "external_fragment", Blend::Over),
            CustomPass => ("draw_vertex", "custom_pass_fragment", Blend::Over),
            Clear => ("resolve_vertex", "clear_fragment", Blend::Replace),
            Resolve => ("resolve_vertex", "resolve_fragment", Blend::Replace),
            Crossfade => ("resolve_vertex", "crossfade_fragment", Blend::Replace),
            GlassPixel => ("draw_vertex", "glass_pixel_fragment", Blend::Replace),
            GlassBlur => ("draw_vertex", "glass_blur_fragment", Blend::Replace),
            GlassFused => ("draw_vertex", "glass_fused_fragment", Blend::Replace),
            GlassDown => ("resolve_vertex", "glass_down", Blend::Replace),
            GlassUp => ("resolve_vertex", "glass_up", Blend::Replace),
            DepthReset => ("resolve_vertex", "depth_reset_fragment", Blend::DepthReset),
        }
    }
}

pub(crate) enum Blend {
    Over,
    Cutout,
    Replace,
    DepthReset,
}

pub(crate) fn compile_library(
    device: &ProtocolObject<dyn MTLDevice>,
    source: &str,
) -> Result<Retained<ProtocolObject<dyn MTLLibrary>>, String> {
    let options = MTLCompileOptions::new();
    options.setMathMode(MTLMathMode::Safe);
    device
        .newLibraryWithSource_options_error(&NSString::from_str(source), Some(&options))
        .map_err(|error| format!("Could not compile Octara Metal shaders: {error}"))
}

pub(crate) fn render_pipeline(
    device: &ProtocolObject<dyn MTLDevice>,
    library: &ProtocolObject<dyn MTLLibrary>,
    vertex: &str,
    fragment: &str,
    color: MTLPixelFormat,
    depth: MTLPixelFormat,
    blend: Blend,
) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>, String> {
    let descriptor = render_descriptor(library, vertex, fragment, color, depth, blend)?;
    create_render_pipeline(device, &descriptor, fragment)
}

pub(crate) fn render_descriptor(
    library: &ProtocolObject<dyn MTLLibrary>,
    vertex: &str,
    fragment: &str,
    color: MTLPixelFormat,
    depth: MTLPixelFormat,
    blend: Blend,
) -> Result<Retained<MTLRenderPipelineDescriptor>, String> {
    let desc = MTLRenderPipelineDescriptor::new();
    let function = |name| library.newFunctionWithName(&NSString::from_str(name)).ok_or_else(|| format!("Missing Metal shader {name}"));
    let vertex_function = function(vertex)?;
    let fragment_function = function(fragment)?;
    desc.setVertexFunction(Some(&vertex_function));
    desc.setFragmentFunction(Some(&fragment_function));
    desc.setDepthAttachmentPixelFormat(depth);
    // The attachment array contains the fixed Metal color attachment slots.
    let attachment = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
    attachment.setPixelFormat(color);
    if matches!(blend, Blend::DepthReset) {
        attachment.setWriteMask(MTLColorWriteMask::None);
    } else if !matches!(blend, Blend::Replace) {
        let source = if matches!(blend, Blend::Cutout) { MTLBlendFactor::Zero } else { MTLBlendFactor::One };
        attachment.setBlendingEnabled(true);
        attachment.setSourceRGBBlendFactor(source);
        attachment.setSourceAlphaBlendFactor(source);
        attachment.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
        attachment.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
    }
    desc.setLabel(Some(&NSString::from_str(fragment)));
    Ok(desc)
}

pub(crate) fn create_render_pipeline(device: &Device, descriptor: &MTLRenderPipelineDescriptor, fragment: &str) -> Result<State, String> {
    device
        .newRenderPipelineStateWithDescriptor_error(descriptor)
        .map_err(|error| format!("Could not create Metal pipeline {fragment}: {error}"))
}

pub(crate) fn archived_render_pipeline(
    device: &Device,
    descriptor: &Retained<MTLRenderPipelineDescriptor>,
    fragment: &str,
    archive_key: &str,
) -> Result<State, String> {
    let path = archive::cache_path(device, archive_key);
    if let Some(state) =
        path.as_deref().and_then(|path| BinaryArchive::load(device, path)).and_then(|cache| cache.lookup(device, descriptor))
    {
        return Ok(state);
    }
    let state = create_render_pipeline(device, descriptor, fragment)?;
    if let Some(path) = path {
        let _ = archive::save(device, &path, std::slice::from_ref(descriptor));
    }
    Ok(state)
}

fn material_library(device: &Device, material: &ShaderMaterial) -> Result<Library, PaintFallback> {
    let author = material.metal_source().ok_or(PaintFallback::UnsupportedProgram)?;
    compile_library(device, &format!("{SHARED_SOURCE}\n{author}\n{MATERIAL_FRAGMENT}")).map_err(|_| PaintFallback::PreparationFailed)
}

const MATERIAL_FRAGMENT: &str = include_str!("shaders/material.metal");

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn prewarm_reuses_and_repairs_the_binary_archive() {
        objc2::rc::autoreleasepool(|_| {
            let Some(device) = MTLCreateSystemDefaultDevice().filter(|device| device.supportsFamily(MTLGPUFamily::Apple7)) else {
                return;
            };
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("pipelines.metalarc");
            let source = CORE_SOURCE;
            let expected = core_variants().count();
            let prewarm = |path: &Path| {
                let mut pipelines = Pipelines::new_unwarmed(&device, source, RenderOptFlags::ALL).unwrap();
                let hits = pipelines.prewarm(&device, Some(path));
                assert_eq!(pipelines.states.iter().flatten().flatten().count(), expected);
                hits
            };
            assert_eq!(prewarm(&path), 0);
            assert_eq!(prewarm(&path), expected);
            let broken = directory.path().join("broken.metalarc");
            std::fs::write(&broken, b"Invalid Metal archive").unwrap();
            std::fs::rename(broken, &path).unwrap();
            assert_eq!(prewarm(&path), 0);
            assert_eq!(prewarm(&path), expected);

            let partial = directory.path().join("partial.metalarc");
            let library = compile_library(&device, source).unwrap();
            let (vertex, fragment, blend) = Pipeline::Crossfade.functions();
            let descriptor = render_descriptor(&library, vertex, fragment, WORKING_FORMAT, MTLPixelFormat::Invalid, blend).unwrap();
            archive::save(&device, &partial, &[descriptor]).unwrap();
            assert_eq!(prewarm(&partial), 1);
            assert_eq!(prewarm(&partial), expected);
        });
    }
}
