//! Validation and composition of author-supplied WebGPU shaders.

use naga::Module;
use naga::valid::{Capabilities, ValidationFlags, Validator};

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

    fn fragment(self) -> &'static str {
        match self {
            Self::Material => MATERIAL_FRAGMENT,
            Self::Backdrop => BACKDROP_FRAGMENT,
        }
    }
}

pub fn compile(kind: Kind, source: &str) -> Result<String, String> {
    compile_fused(kind, source, &[])
}

/// Lowers an ordered list of pointwise color stages into the fragment callable.
///
/// Only the initial backdrop callable receives the texture. Each later stage
/// consumes the preceding color at the same pixel with the original input.
pub fn compile_fused(kind: Kind, source: &str, stages: &[&str]) -> Result<String, String> {
    let callable_source = fused_callable(kind, source, stages)?;
    let callable_module = parse(kind, &callable_source)?;
    if !callable_module.entry_points.is_empty() || !callable_module.global_variables.is_empty() || !callable_module.overrides.is_empty() {
        return Err(format!("expected `{}` in a module without entry points, module-scope variables, or overrides", kind.signature()));
    }

    // Validate the callable as used by a fragment stage, including stage-specific operations.
    let fragment_source = format!("{callable_source}{}", kind.fragment());
    let fragment_module = parse(kind, &fragment_source)?;
    validate(kind, &fragment_module, &fragment_source)?;
    Ok(callable_source)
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

fn parse(kind: Kind, source: &str) -> Result<Module, String> {
    naga::front::wgsl::parse_str(source).map_err(|error| format!("expected `{}`\n{}", kind.signature(), error.emit_to_string(source)))
}

fn validate(kind: Kind, module: &Module, source: &str) -> Result<(), String> {
    Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(module)
        .map(|_| ())
        .map_err(|error| format!("expected `{}`\n{}", kind.signature(), error.emit_to_string(source)))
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
    fn emits_valid_web_shader_callables_without_owning_the_pipeline_entry() {
        for (kind, author_source) in [(Kind::Material, MATERIAL), (Kind::Backdrop, BACKDROP)] {
            let callable = format!("octara_{}", kind.name());
            let source = compile(kind, author_source).unwrap();
            assert!(source.contains(&format!("fn {callable}(")), "{source}");
            assert!(!source.contains("@fragment"), "{source}");
        }
    }

    #[test]
    fn rejects_shader_contract_violations_before_emission() {
        let invalid_signatures = [
            (Kind::Material, "fn material(input: vec4f) -> vec4f { return input; }"),
            (Kind::Material, "fn material(input: MaterialInput) -> vec3f { return input.params.rgb; }"),
            (Kind::Backdrop, "fn backdrop(input: BackdropInput) -> vec4f { return input.params; }"),
        ];
        for (kind, source) in invalid_signatures {
            let error = compile(kind, source).unwrap_err();
            assert!(error.contains(kind.signature()), "{error}");
        }
        for declaration in [
            "@group(0) @binding(0) var image: texture_2d<f32>;",
            "@compute @workgroup_size(1) fn compute() {}",
            "override amount: f32 = 2.0;",
        ] {
            let error = compile(Kind::Material, &format!("{MATERIAL}{declaration}")).unwrap_err();
            assert!(error.contains("without entry points, module-scope variables, or overrides"), "{error}");
        }
    }

    #[test]
    fn fused_stages_are_validated_in_fragment_order() {
        let source = format!(
            "{MATERIAL}
fn tint(input: MaterialInput, color: vec4f) -> vec4f {{
    return vec4f(color.rgb * input.params.rgb, color.a);
}}
fn grain(input: MaterialInput, color: vec4f) -> vec4f {{
    return color + vec4f(dpdx(input.uv.x));
}}"
        );
        assert!(compile_fused(Kind::Material, &source, &["missing"]).is_err());
        assert!(compile_fused(Kind::Material, &source, &["material"]).is_err());
        let shader = compile_fused(Kind::Material, &source, &["tint", "grain"]).unwrap();
        assert!(shader.find("value = tint(input, value);").unwrap() < shader.find("value = grain(input, value);").unwrap());
        assert!(compile_fused(Kind::Material, &source, &["octara_material"]).is_err());
    }
}
