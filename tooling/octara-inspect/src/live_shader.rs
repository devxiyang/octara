use octara::WindowRuntime;
use octara_core::model::{
    custom::{LiveShaderArtifact, ShaderMaterial},
    identity::NodeId,
    paint::PaintProgram,
};
use octara_shader_compiler::Kind;

pub(super) fn compile(window: &WindowRuntime, node: NodeId, wgsl: &str) -> Result<PaintProgram, String> {
    let paint = window.tree().paint(node).and_then(|slot| slot.custom.as_ref()).ok_or("the node has no author shader")?;
    let material = paint.program.downcast_ref::<ShaderMaterial>().ok_or("the node has no WGSL shader material")?;
    let artifact = compile_material(wgsl)?;
    Ok(material.with_live_shader(artifact).into())
}

fn compile_material(source: &str) -> Result<LiveShaderArtifact, String> {
    octara_shader_compiler::compile(Kind::Material, source).map(LiveShaderArtifact::wgsl_callable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webgpu_edits_validate_wgsl_and_reject_invalid_source() {
        compile_material("fn material(input: MaterialInput) -> vec4f { return vec4f(input.uv, 0.2, 1.0); }").unwrap();
        let error = compile_material("fn broken() -> vec4f { return vec4f( }").unwrap_err();
        assert!(error.contains("material") && error.contains("error:"), "{error}");
    }
}
