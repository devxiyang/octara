#![cfg(target_family = "wasm")]
#![forbid(unsafe_code)]

use octara::ShaderArtifact;
use octara_macros::octara_shader;

const MATERIAL: ShaderArtifact =
    octara_shader!(material, "fn material(input: MaterialInput) -> vec4f { return vec4f(input.uv, input.time, 1.0); }",);

const BACKDROP: ShaderArtifact = octara_shader!(
    backdrop,
    "fn backdrop(input: BackdropInput, bg: texture_2d<f32>) -> vec4f {
        return textureLoad(bg, vec2i(input.pixel), 0);
    }",
);

#[test]
fn shader_callables_are_available_to_the_web_renderer() {
    let (ShaderArtifact::Wgsl(material), ShaderArtifact::Wgsl(backdrop)) = (MATERIAL, BACKDROP);
    assert!(material.contains("fn octara_material("));
    assert!(backdrop.contains("fn octara_backdrop("));
}
