//! Ahead-of-time compilation of the common renderer's WGSL source for Vulkan.

use naga::back::{PipelineConstants, pipeline_constants::process_overrides, spv};
use naga::valid::{Capabilities, ValidationFlags, Validator};
use naga::{ResourceBinding, ShaderStage};
use std::fs;
use std::path::{Path, PathBuf};

use ShaderStage::{Fragment, Vertex};

mod physical;

fn main() {
    let repository = PathBuf::from(std::env::args_os().nth(1).expect("repository root"));
    let portable = repository.join("render/octara-render/src/gpu");
    let output = repository.join("render/octara-render-vulkan/src/shaders");
    let source = |name: &str| fs::read_to_string(portable.join(name)).unwrap_or_else(|error| panic!("{name}: {error}"));
    let shared = source("shared.wgsl")
        .replace("@group(0) @binding(0) var<uniform> globals", "var<immediate> globals")
        .replace("origin: vec2f,\n};", "origin: vec2f,\n    chunk_address: vec2u,\n};");
    let gradient = source("gradient.wgsl");
    let programs = [
        ("quad", format!("{shared}{gradient}{}", source("quad.wgsl"))),
        ("shadow", format!("{shared}{}", source("shadow.wgsl"))),
        ("image", format!("{shared}{gradient}{}", source("image.wgsl"))),
        ("glyph", format!("{shared}{}", source("glyphs.wgsl"))),
    ];
    let no_constants = PipelineConstants::default();
    for (name, program) in &programs {
        let shader = Compiler::new(program);
        shader.write(&output, &format!("{name}.vert.spv"), Vertex, "vs", &no_constants);
        shader.write(&output, &format!("{name}.frag.spv"), Fragment, "fs", &no_constants);
        if ["quad", "image"].contains(name) {
            shader.write(&output, &format!("{name}_core.vert.spv"), Vertex, "vs_core", &no_constants);
            shader.write(&output, &format!("{name}_core.frag.spv"), Fragment, "fs_core", &no_constants);
        }
        if matches!(*name, "image" | "glyph") {
            let bindless = bindless_source(program);
            let shader = Compiler::new(&bindless);
            shader.write(&output, &format!("{name}_indexed.frag.spv"), Fragment, "fs", &no_constants);
            if *name == "image" {
                shader.write(&output, "image_core_indexed.frag.spv", Fragment, "fs_core", &no_constants);
            }
        }
        if *name == "image" {
            shader.write(&output, "projected.vert.spv", Vertex, "vs_projected_layer", &no_constants);
            shader.write(&output, "projected.frag.spv", Fragment, "fs_projected_layer", &no_constants);
        }
    }

    // The authored fragment is compiled by octara-shader-macros. This stub is
    // removed when compiling only the vertex entry from the common source.
    let material = format!(
        "{shared}{}\nfn octara_material(uv: vec2f, params: vec4f, time: f32) -> vec4f {{ return vec4f(0.0); }}",
        source("material.wgsl")
    );
    Compiler::new(&material).write(&output, "material.vert.spv", Vertex, "vs", &no_constants);

    let resolve_source = source("resolve.wgsl");
    let resolve = Compiler::new(&resolve_source);
    resolve.write(&output, "resolve.vert.spv", Vertex, "vs", &no_constants);
    for encoding in 0..5 {
        for srgb in [false, true] {
            let constants = [("output_color".into(), f64::from(encoding)), ("srgb_attachment".into(), f64::from(srgb))].into();
            resolve.write(&output, &format!("resolve_{encoding}_{}.frag.spv", u8::from(srgb)), Fragment, "fs", &constants);
        }
    }
    let backdrop = fs::read_to_string(output.join("backdrop_vertex.wgsl")).expect("author backdrop vertex");
    Compiler::new(&backdrop).write(&output, "backdrop.vert.spv", Vertex, "vs_backdrop", &no_constants);
}

fn bindless_source(program: &str) -> String {
    let source = format!("enable wgpu_binding_array;\n{program}");
    source
        .replace(
            "@group(0) @binding(1) var atlas: texture_2d_array<f32>;",
            "@group(1) @binding(0) var atlas: binding_array<texture_2d_array<f32>>;",
        )
        .replace("textureDimensions(atlas)", "textureDimensions(atlas[(image.sample >> 1u) & 0x7fffu])")
        .replace("textureSampleLevel(atlas,", "textureSampleLevel(atlas[(image.sample >> 1u) & 0x7fffu],")
        .replace("textureLoad(atlas, texel, i32(image.sample & 0xffffu)", "textureLoad(atlas[(image.sample >> 1u) & 0x7fffu], texel, i32(image.sample & 1u)")
        .replace("textureLoad(atlas, texel, i32(glyph.layer_flags & 0xffffu)", "textureLoad(atlas[(glyph.layer_flags >> 1u) & 0x7fffu], texel, i32(glyph.layer_flags & 1u)")
        .replace("i32(image.sample & 0xffffu)", "i32(image.sample & 1u)")
}

struct Compiler<'a> {
    module: naga::Module,
    info: naga::valid::ModuleInfo,
    source: &'a str,
}

impl<'a> Compiler<'a> {
    fn new(source: &'a str) -> Self {
        let module = naga::front::wgsl::parse_str(source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
        let info = Validator::new(ValidationFlags::all(), Capabilities::IMMEDIATES | Capabilities::TEXTURE_AND_SAMPLER_BINDING_ARRAY | Capabilities::TEXTURE_AND_SAMPLER_BINDING_ARRAY_NON_UNIFORM_INDEXING)
            .validate(&module)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
        Self { source, module, info }
    }

    fn write(&self, output: &Path, file: &str, stage: ShaderStage, entry: &str, constants: &PipelineConstants) {
        let (module, info) = process_overrides(&self.module, &self.info, Some((stage, entry)), constants)
            .unwrap_or_else(|error| panic!("{file}: {error}\n{}", self.source));
        let binding_map = module
            .global_variables
            .iter()
            .filter_map(|(_, global)| global.binding)
            .map(|binding: ResourceBinding| {
                (binding, spv::BindingInfo { descriptor_set: binding.group, binding: binding.binding, binding_array_size: None })
            })
            .collect();
        let options = spv::Options {
            lang_version: (1, 3),
            flags: spv::WriterFlags::ADJUST_COORDINATE_SPACE,
            fake_missing_bindings: false,
            binding_map,
            ..Default::default()
        };
        let pipeline = spv::PipelineOptions { shader_stage: stage, entry_point: entry.into() };
        let words = spv::write_vec(&module, &info, &options, Some(&pipeline)).unwrap_or_else(|error| panic!("{file}: {error}"));
        let mut words = physical::lower_chunk_headers(words).unwrap_or_else(|error| panic!("{file}: {error}"));
        if file.ends_with("_indexed.frag.spv") {
            // The dynamic WGSL binding array lowers to a UniformConstant runtime
            // array. Declare both Vulkan descriptor capabilities explicitly.
            let capability = (2 << 16) | spirv::Op::Capability as u32;
            words.splice(5..5, [
                capability, spirv::Capability::RuntimeDescriptorArray as u32,
                capability, spirv::Capability::SampledImageArrayNonUniformIndexing as u32,
            ]);
        }
        let bytes: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        fs::write(output.join(file), bytes).unwrap_or_else(|error| panic!("{file}: {error}"));
    }
}
