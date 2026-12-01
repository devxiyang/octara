//! Device-owned Vulkan dynamic-rendering pipelines.

mod cache;
pub(crate) mod compaction;

use crate::device::Device;
use ash::{util, vk};
use cache::PipelineCache;
use octara_model::custom::{ShaderMaterial, SpirVEntry};
use octara_render::plan::OutputColor;
use std::{collections::HashMap, ffi::CStr, io::Cursor, sync::Arc};

macro_rules! shader {
    ($name:literal) => {
        include_bytes!(concat!("shaders/", $name)).as_slice()
    };
}

#[repr(u32)]
pub(crate) enum Binding {
    Globals = 0,
    Atlas = 1,
    Payload = 2,
    Sampler = 3,
    Layer = 4,
    Clips = 5,
    Draws = 6,
    Aux = 7,
    Spatial = 8,
    Projection = 9,
    Chunks = 10,
}

const DRAW_STAGES: vk::ShaderStageFlags =
    vk::ShaderStageFlags::from_raw(vk::ShaderStageFlags::VERTEX.as_raw() | vk::ShaderStageFlags::FRAGMENT.as_raw());
pub(crate) const DRAW_STORAGE_BINDINGS: u32 = 6;

impl Binding {
    fn layout(self, mesh: bool) -> vk::DescriptorSetLayoutBinding<'static> {
        use vk::DescriptorType as Ty;
        let kind = match self {
            Self::Globals | Self::Projection => Ty::UNIFORM_BUFFER,
            Self::Atlas | Self::Layer => Ty::SAMPLED_IMAGE,
            Self::Sampler => Ty::SAMPLER,
            Self::Payload | Self::Clips | Self::Draws | Self::Aux | Self::Spatial | Self::Chunks => Ty::STORAGE_BUFFER,
        };
        let stages = if mesh && matches!(self, Self::Clips | Self::Draws | Self::Spatial | Self::Chunks) {
            DRAW_STAGES | vk::ShaderStageFlags::MESH_EXT
        } else {
            DRAW_STAGES
        };
        vk::DescriptorSetLayoutBinding::default().binding(self as u32).descriptor_type(kind).descriptor_count(1).stage_flags(stages)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum DrawKind {
    Quad,
    QuadCore,
    Cutout,
    Shadow,
    Image,
    ImageCore,
    Glyph,
    IndexedImage,
    IndexedImageCore,
    IndexedGlyph,
    ProjectedLayer,
    Material,
    MeshQuad,
    MeshShadow,
    MeshImage,
    IndexedMeshImage,
}

impl DrawKind {
    pub(crate) fn indexed(self) -> bool {
        matches!(self, Self::IndexedImage | Self::IndexedImageCore | Self::IndexedGlyph | Self::IndexedMeshImage)
    }

    pub(crate) fn mesh(self) -> bool {
        matches!(self, Self::MeshQuad | Self::MeshShadow | Self::MeshImage | Self::IndexedMeshImage)
    }

    pub(crate) fn with_mesh(self) -> Self {
        match self {
            Self::Quad => Self::MeshQuad,
            Self::Shadow => Self::MeshShadow,
            Self::Image => Self::MeshImage,
            Self::IndexedImage => Self::IndexedMeshImage,
            _ => self,
        }
    }

    fn shaders(self) -> Option<(Binary<'static>, Binary<'static>)> {
        let ordinary = |vertex, fragment| (Binary::bytes(c"vs", vertex), Binary::bytes(c"fs", fragment));
        let core = |vertex, fragment| (Binary::bytes(c"vs_core", vertex), Binary::bytes(c"fs_core", fragment));
        let mesh = |fragment| (Binary::bytes(c"main", shader!("hollow.mesh.spv")), Binary::bytes(c"fs", fragment));
        Some(match self {
            Self::Quad | Self::Cutout => ordinary(shader!("quad.vert.spv"), shader!("quad.frag.spv")),
            Self::QuadCore => core(shader!("quad_core.vert.spv"), shader!("quad_core.frag.spv")),
            Self::Shadow => ordinary(shader!("shadow.vert.spv"), shader!("shadow.frag.spv")),
            Self::Image => ordinary(shader!("image.vert.spv"), shader!("image.frag.spv")),
            Self::ImageCore => core(shader!("image_core.vert.spv"), shader!("image_core.frag.spv")),
            Self::Glyph => ordinary(shader!("glyph.vert.spv"), shader!("glyph.frag.spv")),
            Self::IndexedImage => ordinary(shader!("image.vert.spv"), shader!("image_indexed.frag.spv")),
            Self::IndexedImageCore => core(shader!("image_core.vert.spv"), shader!("image_core_indexed.frag.spv")),
            Self::IndexedGlyph => ordinary(shader!("glyph.vert.spv"), shader!("glyph_indexed.frag.spv")),
            Self::ProjectedLayer => (
                Binary::bytes(c"vs_projected_layer", shader!("projected.vert.spv")),
                Binary::bytes(c"fs_projected_layer", shader!("projected.frag.spv")),
            ),
            Self::Material => return None,
            Self::MeshQuad => mesh(shader!("quad.frag.spv")),
            Self::MeshShadow => mesh(shader!("shadow.frag.spv")),
            Self::MeshImage => mesh(shader!("image.frag.spv")),
            Self::IndexedMeshImage => mesh(shader!("image_indexed.frag.spv")),
        })
    }
}

struct Layout {
    device: Arc<Device>,
    set: vk::DescriptorSetLayout,
    pipeline: vk::PipelineLayout,
    table: Option<vk::DescriptorSetLayout>,
}

impl Layout {
    fn new(
        device: Arc<Device>,
        bindings: &[vk::DescriptorSetLayoutBinding<'_>],
        push: &[vk::PushConstantRange],
        table_count: u32,
    ) -> Result<Self, vk::Result> {
        let raw = device.raw();
        // SAFETY: Vulkan copies the bindings and ranges during these calls.
        unsafe {
            let set = raw.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(bindings), None)?;
            let table = if table_count == 0 {
                None
            } else {
                let bindings = [vk::DescriptorSetLayoutBinding::default()
                    .binding(0)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .descriptor_count(table_count)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
                match raw.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None) {
                    Ok(layout) => Some(layout),
                    Err(error) => {
                        raw.destroy_descriptor_set_layout(set, None);
                        return Err(error);
                    }
                }
            };
            let sets = [set, table.unwrap_or_default()];
            let info =
                vk::PipelineLayoutCreateInfo::default().set_layouts(&sets[..1 + usize::from(table.is_some())]).push_constant_ranges(push);
            match raw.create_pipeline_layout(&info, None) {
                Ok(pipeline) => Ok(Self { device, set, pipeline, table }),
                Err(error) => {
                    raw.destroy_descriptor_set_layout(set, None);
                    if let Some(table) = table {
                        raw.destroy_descriptor_set_layout(table, None);
                    }
                    Err(error)
                }
            }
        }
    }
}

impl Drop for Layout {
    fn drop(&mut self) {
        // SAFETY: This object uniquely owns both layouts on the retained device.
        unsafe {
            self.device.raw().destroy_pipeline_layout(self.pipeline, None);
            self.device.raw().destroy_descriptor_set_layout(self.set, None);
            if let Some(table) = self.table {
                self.device.raw().destroy_descriptor_set_layout(table, None);
            }
        }
    }
}

type DrawKey = (DrawKind, vk::Format, vk::Format);
type MaterialKey = (usize, usize, vk::Format, vk::Format);
type ResolveKey = (vk::Format, OutputColor);

pub(crate) struct Pipelines {
    device: Arc<Device>,
    cache: PipelineCache,
    draw_layout: Layout,
    resolve_layout: Layout,
    draws: HashMap<DrawKey, vk::Pipeline>,
    materials: HashMap<MaterialKey, vk::Pipeline>,
    #[cfg(debug_assertions)]
    live_materials: HashMap<MaterialKey, (Result<vk::Pipeline, String>, ShaderMaterial)>,
    resolves: HashMap<ResolveKey, vk::Pipeline>,
}

impl Pipelines {
    pub(crate) fn new(device: Arc<Device>, max_textures: u32) -> Result<Self, String> {
        use Binding::*;
        let mesh = device.capabilities().mesh_shaders;
        let bindings =
            [Globals, Atlas, Payload, Sampler, Layer, Clips, Draws, Aux, Spatial, Projection, Chunks].map(|binding| binding.layout(mesh));
        let ordinary = vk::PushConstantRange::default().stage_flags(DRAW_STAGES).size(24);
        let extra = vk::PushConstantRange::default().stage_flags(vk::ShaderStageFlags::MESH_EXT).size(28);
        let ranges = [ordinary, extra];
        let push = &ranges[..1 + usize::from(mesh)];
        let draw_layout = device.check("create Vulkan draw layout", Layout::new(device.clone(), &bindings, push, max_textures))?;
        let bindings = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
        let resolve_layout = device.check("create Vulkan resolve layout", Layout::new(device.clone(), &bindings, &[], 0))?;
        let cache = device.check("create Vulkan pipeline cache", PipelineCache::new(device.clone()))?;
        Ok(Self {
            device,
            cache,
            draw_layout,
            resolve_layout,
            draws: HashMap::new(),
            materials: HashMap::new(),
            #[cfg(debug_assertions)]
            live_materials: HashMap::new(),
            resolves: HashMap::new(),
        })
    }

    pub(crate) fn draw_set_layout(&self) -> vk::DescriptorSetLayout {
        self.draw_layout.set
    }

    pub(crate) fn texture_set_layout(&self) -> Option<vk::DescriptorSetLayout> {
        self.draw_layout.table
    }

    pub(crate) fn draw_layout(&self) -> vk::PipelineLayout {
        self.draw_layout.pipeline
    }

    pub(crate) fn resolve_set_layout(&self) -> vk::DescriptorSetLayout {
        self.resolve_layout.set
    }

    pub(crate) fn resolve_layout(&self) -> vk::PipelineLayout {
        self.resolve_layout.pipeline
    }

    pub(crate) fn draw(&mut self, kind: DrawKind, color: vk::Format, depth: vk::Format) -> Result<vk::Pipeline, String> {
        let key = (kind, color, depth);
        if let Some(&pipeline) = self.draws.get(&key) {
            return Ok(pipeline);
        }
        let (vertex, fragment) = kind.shaders().ok_or("Vulkan material pipeline needs an AOT fragment shader")?;
        let spec = Graphics::draw(self.draw_layout(), color, depth, kind);
        let pipeline = self.device.check("create Vulkan draw pipeline", self.create(spec, vertex, fragment))?;
        self.draws.insert(key, pipeline);
        Ok(pipeline)
    }

    pub(crate) fn material(&mut self, shader: &ShaderMaterial, color: vk::Format, depth: vk::Format) -> Result<vk::Pipeline, String> {
        let Some((words, SpirVEntry::Material)) = shader.spirv_source() else { return Err("expected a Vulkan material fragment".into()) };
        let key = (words.as_ptr().addr(), words.len(), color, depth);
        if let Some(&pipeline) = self.materials.get(&key) {
            return Ok(pipeline);
        }
        #[cfg(debug_assertions)]
        if let Some((pipeline, _shader)) = self.live_materials.get(&key) {
            return pipeline.clone();
        }
        let spec = Graphics::draw(self.draw_layout(), color, depth, DrawKind::Material);
        let vertex = Binary::bytes(c"vs", shader!("material.vert.spv"));
        let fragment = Binary::words(c"octara_material_fragment", words);
        let pipeline = self.device.check("create Vulkan material pipeline", self.create(spec, vertex, fragment));
        #[cfg(debug_assertions)]
        if shader.is_live_patch() {
            // Retain the owned words used as the key for successes and failures.
            self.live_materials.insert(key, (pipeline.clone(), shader.retain()));
            return pipeline;
        }
        let pipeline = pipeline?;
        self.materials.insert(key, pipeline);
        Ok(pipeline)
    }

    pub(crate) fn resolve(&mut self, color: vk::Format, encoding: OutputColor) -> Result<vk::Pipeline, String> {
        if let Some(&pipeline) = self.resolves.get(&(color, encoding)) {
            return Ok(pipeline);
        }
        let srgb = matches!(color, vk::Format::B8G8R8A8_SRGB | vk::Format::R8G8B8A8_SRGB | vk::Format::A8B8G8R8_SRGB_PACK32);
        let bytes = match (encoding, srgb) {
            (OutputColor::Linear, false) => shader!("resolve_0_0.frag.spv"),
            (OutputColor::Linear, true) => shader!("resolve_0_1.frag.spv"),
            (OutputColor::SrgbOpaque, false) => shader!("resolve_1_0.frag.spv"),
            (OutputColor::SrgbOpaque, true) => shader!("resolve_1_1.frag.spv"),
            (OutputColor::SrgbStraight, false) => shader!("resolve_2_0.frag.spv"),
            (OutputColor::SrgbStraight, true) => shader!("resolve_2_1.frag.spv"),
            (OutputColor::SrgbPremultiplied, false) => shader!("resolve_3_0.frag.spv"),
            (OutputColor::SrgbPremultiplied, true) => shader!("resolve_3_1.frag.spv"),
            (OutputColor::DisplayP3Extended, false) => shader!("resolve_4_0.frag.spv"),
            (OutputColor::DisplayP3Extended, true) => shader!("resolve_4_1.frag.spv"),
        };
        let spec = Graphics::fullscreen(self.resolve_layout(), color);
        let pipeline = self.device.check(
            "create Vulkan resolve pipeline",
            self.create(spec, Binary::bytes(c"vs", shader!("resolve.vert.spv")), Binary::bytes(c"fs", bytes)),
        )?;
        self.resolves.insert((color, encoding), pipeline);
        Ok(pipeline)
    }

    /// The caller retains the supplied layout and destroys the returned pipeline.
    pub(crate) fn fullscreen(
        &self,
        layout: vk::PipelineLayout,
        color: vk::Format,
        vertex: (&CStr, &[u8]),
        fragment: (&CStr, &[u32]),
    ) -> Result<vk::Pipeline, vk::Result> {
        self.create(Graphics::fullscreen(layout, color), Binary::bytes(vertex.0, vertex.1), Binary::words(fragment.0, fragment.1))
    }

    fn create(&self, spec: Graphics, vertex: Binary<'_>, fragment: Binary<'_>) -> Result<vk::Pipeline, vk::Result> {
        let device = self.device.raw();
        let vs = Shader::new(device, vertex.code)?;
        let fs = Shader::new(device, fragment.code)?;
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(if spec.mesh { vk::ShaderStageFlags::MESH_EXT } else { vk::ShaderStageFlags::VERTEX })
                .module(vs.module)
                .name(vertex.name),
            vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::FRAGMENT).module(fs.module).name(fragment.name),
        ];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(spec.topology);
        let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default().polygon_mode(vk::PolygonMode::FILL).line_width(1.0);
        let msaa = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let depth = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(spec.depth != vk::Format::UNDEFINED)
            .depth_write_enable(spec.core)
            .depth_compare_op(if spec.core { vk::CompareOp::GREATER } else { vk::CompareOp::GREATER_OR_EQUAL });
        let attachments = [spec.blend.attachment()];
        let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments);
        let states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&states);
        let formats = [spec.color];
        let mut rendering =
            vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&formats).depth_attachment_format(spec.depth);
        let mut info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&msaa)
            .depth_stencil_state(&depth)
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(spec.layout)
            .push_next(&mut rendering);
        if !spec.mesh {
            info = info.vertex_input_state(&vertex_input).input_assembly_state(&assembly);
        }
        // SAFETY: All create-info storage is live through the call, the layout
        // and shaders belong to this device, and the cache has a single owner.
        unsafe {
            match device.create_graphics_pipelines(self.cache.handle(), &[info], None) {
                Ok(pipelines) => Ok(pipelines[0]),
                Err((partial, error)) => {
                    for pipeline in partial {
                        device.destroy_pipeline(pipeline, None);
                    }
                    Err(error)
                }
            }
        }
    }
}

impl Drop for Pipelines {
    fn drop(&mut self) {
        // SAFETY: The renderer has drained the timeline and owns these pipelines.
        unsafe {
            for pipeline in self.draws.values().chain(self.materials.values()).chain(self.resolves.values()) {
                self.device.raw().destroy_pipeline(*pipeline, None);
            }
            #[cfg(debug_assertions)]
            for pipeline in self.live_materials.values().filter_map(|(pipeline, _)| pipeline.as_ref().ok()) {
                self.device.raw().destroy_pipeline(*pipeline, None);
            }
        }
    }
}

enum Blend {
    Replace,
    Premultiplied,
    Cutout,
}

impl Blend {
    fn attachment(&self) -> vk::PipelineColorBlendAttachmentState {
        let output = vk::PipelineColorBlendAttachmentState::default().color_write_mask(vk::ColorComponentFlags::RGBA);
        let source = match self {
            Self::Replace => return output,
            Self::Premultiplied => vk::BlendFactor::ONE,
            Self::Cutout => vk::BlendFactor::ZERO,
        };
        output
            .blend_enable(true)
            .src_color_blend_factor(source)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(source)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .alpha_blend_op(vk::BlendOp::ADD)
    }
}

struct Graphics {
    layout: vk::PipelineLayout,
    color: vk::Format,
    depth: vk::Format,
    topology: vk::PrimitiveTopology,
    core: bool,
    mesh: bool,
    blend: Blend,
}

impl Graphics {
    fn fullscreen(layout: vk::PipelineLayout, color: vk::Format) -> Self {
        Self {
            layout,
            color,
            depth: vk::Format::UNDEFINED,
            topology: vk::PrimitiveTopology::TRIANGLE_LIST,
            core: false,
            mesh: false,
            blend: Blend::Replace,
        }
    }

    fn draw(layout: vk::PipelineLayout, color: vk::Format, depth: vk::Format, kind: DrawKind) -> Self {
        let core = matches!(kind, DrawKind::QuadCore | DrawKind::ImageCore | DrawKind::IndexedImageCore);
        let blend = if core {
            Blend::Replace
        } else if kind == DrawKind::Cutout {
            Blend::Cutout
        } else {
            Blend::Premultiplied
        };
        Self { layout, color, depth, topology: vk::PrimitiveTopology::TRIANGLE_STRIP, core, mesh: kind.mesh(), blend }
    }
}

enum Code<'a> {
    Bytes(&'a [u8]),
    Words(&'a [u32]),
}

struct Binary<'a> {
    name: &'a CStr,
    code: Code<'a>,
}

impl<'a> Binary<'a> {
    fn bytes(name: &'a CStr, bytes: &'a [u8]) -> Self {
        Self { name, code: Code::Bytes(bytes) }
    }

    fn words(name: &'a CStr, words: &'a [u32]) -> Self {
        Self { name, code: Code::Words(words) }
    }
}

struct Shader<'a> {
    device: &'a ash::Device,
    module: vk::ShaderModule,
}

impl<'a> Shader<'a> {
    fn new(device: &'a ash::Device, code: Code<'_>) -> Result<Self, vk::Result> {
        let owned;
        let words = match code {
            Code::Bytes(bytes) => {
                owned = util::read_spv(&mut Cursor::new(bytes)).map_err(|_| vk::Result::ERROR_INVALID_SHADER_NV)?;
                owned.as_slice()
            }
            Code::Words(words) => words,
        };
        if words.len() < 5 || words[0] != 0x0723_0203 {
            return Err(vk::Result::ERROR_INVALID_SHADER_NV);
        }
        // SAFETY: These words came from the validated shader compiler. They are
        // aligned and live through shader module creation.
        let module = unsafe { device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(words), None)? };
        Ok(Self { device, module })
    }
}

impl Drop for Shader<'_> {
    fn drop(&mut self) {
        // SAFETY: Graphics pipeline creation has finished reading the module.
        unsafe { self.device.destroy_shader_module(self.module, None) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::Instance;

    #[test]
    fn builds_the_aot_draw_and_resolve_pipelines_on_vulkan_13() {
        let device = Instance::new().and_then(|instance| Device::new(instance, None));
        let device = match device {
            Ok(device) => device,
            Err(error) if std::env::var_os("OCTARA_REQUIRE_GPU").is_none() => {
                eprintln!("Vulkan 1.3 not available: {error}");
                return;
            }
            Err(error) => panic!("{error}"),
        };
        let depth = device.depth_format();
        let capabilities = device.capabilities();
        let mut pipelines = Pipelines::new(device, capabilities.bindless_textures).unwrap();
        let working = vk::Format::R16G16B16A16_SFLOAT;
        for kind in [
            DrawKind::Quad,
            DrawKind::QuadCore,
            DrawKind::Cutout,
            DrawKind::Shadow,
            DrawKind::Image,
            DrawKind::ImageCore,
            DrawKind::Glyph,
            DrawKind::ProjectedLayer,
        ] {
            let first = pipelines.draw(kind, working, depth).unwrap();
            assert_eq!(pipelines.draw(kind, working, depth).unwrap(), first);
        }
        let png = pipelines.resolve(vk::Format::R8G8B8A8_UNORM, OutputColor::SrgbStraight).unwrap();
        assert_eq!(pipelines.resolve(vk::Format::R8G8B8A8_UNORM, OutputColor::SrgbStraight).unwrap(), png);
        let display = pipelines.resolve(vk::Format::B8G8R8A8_SRGB, OutputColor::SrgbPremultiplied).unwrap();
        assert_ne!(display, png);
    }
}
