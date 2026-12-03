//! Validation and target translation for Octara author shaders.

use naga::back::{hlsl, msl, spv};
use naga::valid::{Capabilities, ModuleInfo, ValidationFlags, Validator};
use naga::{Module, ResourceBinding, ShaderStage};

const MATERIAL_INPUT: &str = "
struct MaterialInput {
    uv: vec2f,
    params: vec4f,
    time: f32,
}

";

const BACKDROP_INPUT: &str = "
struct BackdropInput {
    uv: vec2f,
    params: vec4f,
    time: f32,
    pixel: vec2f,
}

";

const MATERIAL_FRAGMENT: &str = "
@fragment
fn octara_material_fragment(
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) params: vec4f,
    @location(2) @interpolate(flat) time: f32,
) -> @location(0) vec4f {
    return octara_material(uv, params, time);
}
";

const BACKDROP_FRAGMENT: &str = "
@group(0) @binding(0) var octara_background: texture_2d<f32>;

@fragment
fn octara_backdrop_fragment(
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) params: vec4f,
    @location(2) @interpolate(flat) time: f32,
    @location(3) pixel: vec2f,
) -> @location(0) vec4f {
    return octara_backdrop(uv, params, time, pixel, octara_background);
}
";

const VULKAN_SHARED: &str = include_str!("vulkan/shared.wgsl");
const VULKAN_MATERIAL: &str = include_str!("vulkan/material.wgsl");
const BACKGROUND_BINDING: ResourceBinding = ResourceBinding { group: 0, binding: 0 };

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Material,
    Backdrop,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Material => "material",
            Self::Backdrop => "backdrop",
        }
    }

    fn signature(self) -> &'static str {
        match self {
            Self::Material => "fn material(input: MaterialInput) -> vec4f",
            Self::Backdrop => "fn backdrop(input: BackdropInput, bg: texture_2d<f32>) -> vec4f",
        }
    }

    fn fragment(self) -> (&'static str, &'static str) {
        match self {
            Self::Material => ("octara_material_fragment", MATERIAL_FRAGMENT),
            Self::Backdrop => ("octara_backdrop_fragment", BACKDROP_FRAGMENT),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Backend {
    Metal,
    SpirV,
    Hlsl,
    Wgsl,
}

#[derive(Debug)]
pub enum Artifact {
    Metal(String),
    SpirV(Vec<u32>),
    Hlsl(String),
    Wgsl(String),
}

pub fn compile(kind: Kind, backend: Backend, source: &str) -> Result<Artifact, String> {
    compile_fused(kind, backend, source, &[])
}

/// Lowers an ordered list of pointwise color stages into the fragment callable.
///
/// Only the initial backdrop callable receives the texture. Each later stage
/// consumes the preceding color at the same pixel with the original input.
pub fn compile_fused(kind: Kind, backend: Backend, source: &str, stages: &[&str]) -> Result<Artifact, String> {
    let callable_source = fused_callable(kind, source, stages)?;
    let callable_module = parse(kind, &callable_source)?;
    if !callable_module.entry_points.is_empty() || !callable_module.global_variables.is_empty() || !callable_module.overrides.is_empty() {
        return Err(format!("expected `{}` in a module without entry points, module-scope variables, or overrides", kind.signature()));
    }

    // Validate the callable as used by a fragment stage, including stage-specific operations.
    let (entry, fragment) = kind.fragment();
    let fragment_source = format!("{callable_source}{fragment}");
    let fragment_module = parse(kind, &fragment_source)?;
    let fragment_info = validate(kind, &fragment_module, &fragment_source)?;
    match backend {
        Backend::Metal => {
            let info = validate(kind, &callable_module, &callable_source)?;
            let options = msl::Options { lang_version: (2, 3), ..Default::default() };
            msl::write_string(&callable_module, &info, &options, &msl::PipelineOptions::default())
                .map(|(source, _)| Artifact::Metal(source))
                .map_err(|error| format!("could not emit Octara Metal shader: {error}"))
        }
        Backend::SpirV => {
            let source = match kind {
                Kind::Material => format!("{callable_source}\n{}", vulkan_material_wrapper()),
                Kind::Backdrop => fragment_source.replace(
                    "return octara_backdrop(uv, params, time, pixel, octara_background);",
                    "let color = octara_backdrop(uv, params, time, pixel, octara_background);\n    let alpha = clamp(color.a, 0.0, 1.0);\n    return vec4f(color.rgb * alpha, alpha);",
                ),
            };
            let module = parse(kind, &source)?;
            let info = validate(kind, &module, &source)?;
            spirv(&module, &info, entry).map(Artifact::SpirV)
        }
        Backend::Hlsl => hlsl(&fragment_module, &fragment_info, entry).map(Artifact::Hlsl),
        Backend::Wgsl => Ok(Artifact::Wgsl(callable_source)),
    }
}

fn fused_callable(kind: Kind, source: &str, stages: &[&str]) -> Result<String, String> {
    use std::fmt::Write as _;

    let (input, declaration, arguments, sample) = match kind {
        Kind::Material => (MATERIAL_INPUT, "", "", ""),
        Kind::Backdrop => (BACKDROP_INPUT, ", pixel: vec2f, bg: texture_2d<f32>", ", pixel", ", bg"),
    };
    let (name, input_type) = match kind {
        Kind::Material => ("material", "MaterialInput"),
        Kind::Backdrop => ("backdrop", "BackdropInput"),
    };
    let mut callable = format!("{source}\n{input}\nfn octara_{name}(uv: vec2f, params: vec4f, time: f32{declaration}) -> vec4f {{\n");
    writeln!(callable, "    let input = {input_type}(uv, params, time{arguments});").unwrap();
    writeln!(callable, "    var value = {name}(input{sample});").unwrap();
    for stage in stages {
        if stage.starts_with("octara_")
            || !stage.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
            || !stage.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        {
            return Err(format!("invalid Octara shader stage name `{stage}`"));
        }
        writeln!(callable, "    value = {stage}(input, value);").unwrap();
    }
    callable.push_str("    return value;\n}\n");
    Ok(callable)
}

fn vulkan_material_wrapper() -> String {
    let shader = format!("{VULKAN_SHARED}\n{VULKAN_MATERIAL}").replace("override FRAGMENT_CLIPPING:", "const FRAGMENT_CLIPPING:");
    // These definitions share a WGSL module with the author callable. Put all
    // renderer declarations in the reserved namespace without changing their ABI.
    let names: std::collections::HashSet<_> = shader
        .lines()
        .filter_map(|line| {
            let declaration = ["struct ", "fn ", "const "].into_iter().find_map(|prefix| line.strip_prefix(prefix));
            let declaration =
                declaration.or_else(|| line.starts_with("@group").then(|| line.rsplit_once("> ").map(|(_, tail)| tail)).flatten())?;
            Some(declaration.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_')).next().unwrap())
        })
        .collect();
    let mut wrapper = String::with_capacity(shader.len());
    let mut start = 0;
    for (offset, ch) in shader.char_indices().filter(|&(_, ch)| !(ch.is_ascii_alphanumeric() || ch == '_')) {
        let name = &shader[start..offset];
        if name == "fs_material" {
            wrapper.push_str("octara_material_fragment");
        } else {
            if names.contains(name) {
                wrapper.push_str("octara_vk_");
            }
            wrapper.push_str(name);
        }
        wrapper.push(ch);
        start = offset + ch.len_utf8();
    }
    wrapper.push_str(&shader[start..]);
    wrapper
}

fn parse(kind: Kind, source: &str) -> Result<Module, String> {
    naga::front::wgsl::parse_str(source).map_err(|error| format!("expected `{}`\n{}", kind.signature(), error.emit_to_string(source)))
}

fn validate(kind: Kind, module: &Module, source: &str) -> Result<ModuleInfo, String> {
    Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(module)
        .map_err(|error| format!("expected `{}`\n{}", kind.signature(), error.emit_to_string(source)))
}

fn spirv(module: &Module, info: &ModuleInfo, entry: &str) -> Result<Vec<u32>, String> {
    let options = spv::Options {
        flags: spv::WriterFlags::empty(),
        fake_missing_bindings: false,
        binding_map: module
            .global_variables
            .iter()
            .filter_map(|(_, variable)| {
                variable.binding.map(|binding| {
                    (binding, spv::BindingInfo { descriptor_set: binding.group, binding: binding.binding, binding_array_size: None })
                })
            })
            .collect(),
        ..Default::default()
    };
    let pipeline = spv::PipelineOptions { shader_stage: ShaderStage::Fragment, entry_point: entry.into() };
    spv::write_vec(module, info, &options, Some(&pipeline)).map_err(|error| format!("could not emit Octara SPIR-V shader: {error}"))
}

fn hlsl(module: &Module, info: &ModuleInfo, entry: &str) -> Result<String, String> {
    let options = hlsl::Options {
        shader_model: hlsl::ShaderModel::V6_6,
        fake_missing_bindings: false,
        binding_map: [(BACKGROUND_BINDING, hlsl::BindTarget::default())].into(),
        ..Default::default()
    };
    let pipeline = hlsl::PipelineOptions { entry_point: Some((ShaderStage::Fragment, entry.into())) };
    let mut source = String::new();
    let reflection = hlsl::Writer::new(&mut source, &options, &pipeline)
        .write(module, info, None)
        .map_err(|error| format!("could not emit Octara HLSL shader: {error}"))?;
    match reflection.entry_point_names.as_slice() {
        [Ok(name)] if name == entry => Ok(source),
        [Err(error)] => Err(format!("could not emit Octara HLSL shader: {error}")),
        _ => Err(format!("missing Octara HLSL entry point `{entry}`")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MATERIAL: &str = "
fn material(input: MaterialInput) -> vec4f {
    return vec4f(input.uv, dpdx(input.params.x + input.time), 1.0);
}
";
    const BACKDROP: &str = "
fn backdrop(input: BackdropInput, bg: texture_2d<f32>) -> vec4f {
    return textureLoad(bg, vec2i(input.pixel), 0);
}
";

    #[test]
    fn emits_both_renderer_abis_for_each_target() {
        for (kind, author_source) in [(Kind::Material, MATERIAL), (Kind::Backdrop, BACKDROP)] {
            let callable = format!("octara_{}", kind.name());
            let (entry, _) = kind.fragment();
            let Artifact::Metal(source) = compile(kind, Backend::Metal, author_source).unwrap() else { unreachable!() };
            assert!(source.contains(&format!("{callable}(")), "{source}");
            assert!(!source.contains(entry), "{source}");

            let Artifact::Wgsl(source) = compile(kind, Backend::Wgsl, author_source).unwrap() else { unreachable!() };
            assert!(source.contains(&format!("fn {callable}(")), "{source}");
            assert!(!source.contains(entry), "{source}");

            let Artifact::SpirV(words) = compile(kind, Backend::SpirV, author_source).unwrap() else { unreachable!() };
            assert_eq!(words[0], 0x0723_0203);
            assert!(
                words[5..]
                    .iter()
                    .flat_map(|word| word.to_le_bytes())
                    .collect::<Vec<_>>()
                    .windows(entry.len())
                    .any(|bytes| bytes == entry.as_bytes())
            );

            let Artifact::Hlsl(source) = compile(kind, Backend::Hlsl, author_source).unwrap() else { unreachable!() };
            assert!(source.contains(&format!("{entry}(")), "{source}");
            assert!(
                source.contains("LOC0") && source.contains("LOC1") && source.contains("LOC2") && source.contains("SV_Target0"),
                "{source}"
            );
            if matches!(kind, Kind::Backdrop) {
                assert!(source.contains("LOC3") && source.contains("register(t0)"), "{source}");
            }
        }
    }

    #[test]
    fn packaged_vulkan_helpers_match_the_core_draw_abi() {
        let gpu = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../render/octara-render/src/gpu");
        for (name, packaged) in [("shared.wgsl", VULKAN_SHARED), ("material.wgsl", VULKAN_MATERIAL)] {
            let path = gpu.join(name);
            if gpu.exists() {
                assert_eq!(std::fs::read_to_string(&path).expect("core draw ABI"), packaged, "{}", path.display());
            }
        }
        const AUTHORS_WITH_GENERIC_NAMES: &str = "
struct Globals { sample: f32 }
fn coverage(value: f32) -> f32 { return value; }
fn material(input: MaterialInput) -> vec4f {
    let globals = Globals(coverage(input.params.x));
    return vec4f(globals.sample, input.uv, 1.0);
}
";
        assert!(compile(Kind::Material, Backend::SpirV, AUTHORS_WITH_GENERIC_NAMES).is_ok());
    }

    #[test]
    fn rejects_shader_contract_violations_before_emission() {
        let invalid_signatures = [
            (Kind::Material, "fn material(input: vec4f) -> vec4f { return input; }"),
            (Kind::Material, "fn material(input: MaterialInput) -> vec3f { return input.params.rgb; }"),
            (Kind::Backdrop, "fn backdrop(input: BackdropInput) -> vec4f { return input.params; }"),
        ];
        for (kind, source) in invalid_signatures {
            let error = compile(kind, Backend::Wgsl, source).unwrap_err();
            assert!(error.contains(kind.signature()), "{error}");
        }
        for declaration in [
            "@group(0) @binding(0) var image: texture_2d<f32>;",
            "@compute @workgroup_size(1) fn compute() {}",
            "override amount: f32 = 2.0;",
        ] {
            let error = compile(Kind::Material, Backend::Wgsl, &format!("{MATERIAL}{declaration}")).unwrap_err();
            assert!(error.contains("without entry points, module-scope variables, or overrides"), "{error}");
        }
    }

    #[test]
    fn fused_stages_are_validated_in_fragment_order_on_every_backend() {
        let source = format!(
            "{MATERIAL}
fn tint(input: MaterialInput, color: vec4f) -> vec4f {{
    return vec4f(color.rgb * input.params.rgb, color.a);
}}
fn grain(input: MaterialInput, color: vec4f) -> vec4f {{
    return color + vec4f(dpdx(input.uv.x));
}}"
        );
        for backend in [Backend::Metal, Backend::SpirV, Backend::Hlsl, Backend::Wgsl] {
            compile_fused(Kind::Material, backend, &source, &["tint", "grain"]).unwrap();
            assert!(compile_fused(Kind::Material, backend, &source, &["missing"]).is_err());
            assert!(compile_fused(Kind::Material, backend, &source, &["material"]).is_err());
        }
        let Artifact::Wgsl(shader) = compile_fused(Kind::Material, Backend::Wgsl, &source, &["tint", "grain"]).unwrap() else {
            unreachable!()
        };
        assert!(shader.find("value = tint(input, value);").unwrap() < shader.find("value = grain(input, value);").unwrap());
        assert!(compile_fused(Kind::Material, Backend::Wgsl, &source, &["octara_material"]).is_err());
    }
}
