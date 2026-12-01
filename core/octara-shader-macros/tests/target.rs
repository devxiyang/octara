#![forbid(unsafe_code)]

use octara::ShaderArtifact;
use octara_shader_macros::octara_shader;

const MATERIAL: ShaderArtifact =
    octara_shader!(material, "fn material(input: MaterialInput) -> vec4f { return vec4f(input.uv, input.time, 1.0); }",);

const BACKDROP: ShaderArtifact = octara_shader!(
    backdrop,
    "fn backdrop(input: BackdropInput, bg: texture_2d<f32>) -> vec4f {
        return textureLoad(bg, vec2i(input.pixel), 0);
    }",
);

#[cfg(target_vendor = "apple")]
const _: () = assert!(matches!((MATERIAL, BACKDROP), (ShaderArtifact::Metal(_), ShaderArtifact::Metal(_))));

#[cfg(any(target_os = "linux", target_os = "android"))]
const _: () = {
    use octara::SpirVEntry;
    let (ShaderArtifact::SpirV(material), ShaderArtifact::SpirV(backdrop)) = (MATERIAL, BACKDROP) else {
        panic!("expected SPIR-V");
    };
    assert!(matches!(material.entry(), SpirVEntry::Material));
    assert!(matches!(backdrop.entry(), SpirVEntry::Backdrop));
    assert!(material.words()[0] == 0x0723_0203);
    assert!(backdrop.words()[0] == 0x0723_0203);
};

#[cfg(target_os = "windows")]
const _: () = assert!(matches!((MATERIAL, BACKDROP), (ShaderArtifact::Hlsl(_), ShaderArtifact::Hlsl(_))));

#[cfg(target_family = "wasm")]
const _: () = assert!(matches!((MATERIAL, BACKDROP), (ShaderArtifact::Wgsl(_), ShaderArtifact::Wgsl(_))));
