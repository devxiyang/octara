use octara::{BackdropEffect, PaintProgram, ShaderArtifact, ShaderMaterial};

const SHADER: &str = concat!(include_str!("palette.wgsl"), include_str!("glass.wgsl"));

pub(super) fn program() -> PaintProgram {
    BackdropEffect::Shader(ShaderMaterial::new(ShaderArtifact::Wgsl(SHADER))).into()
}
