use octara::WindowRuntime;
use octara::runtime::task::{WorkerPool, WorkerQos};
use octara_core::model::{
    custom::{BackdropEffect, LiveShaderArtifact, ShaderMaterial, SpirVEntry},
    identity::NodeId,
    paint::PaintProgram,
    telemetry::FrameBackend,
};
use octara_shader_compiler::{Artifact, Backend, Kind};
use std::{sync::mpsc, time::Duration};

pub(super) fn compile(window: &WindowRuntime, node: NodeId, wgsl: String, backend: FrameBackend) -> Result<PaintProgram, String> {
    let paint = window.tree().paint(node).and_then(|slot| slot.custom.as_ref()).ok_or("the node has no author shader")?;
    let (kind, material) = if let Some(material) = paint.program.downcast_ref::<ShaderMaterial>() {
        (Kind::Material, material)
    } else if let Some(BackdropEffect::Shader(material)) = paint.program.downcast_ref::<BackdropEffect>() {
        (Kind::Backdrop, material)
    } else {
        return Err("the node has no author shader".into());
    };
    let backend = match backend {
        FrameBackend::NativeMetal => Backend::Metal,
        FrameBackend::NativeVulkan => Backend::SpirV,
        FrameBackend::NativeWgpu => Backend::Wgsl,
        _ => return Err("shader patching requires a native GPU renderer".into()),
    };
    let material = material.with_live_shader(compile_on_worker(kind, backend, wgsl)?);
    Ok(match kind {
        Kind::Material => material.into(),
        Kind::Backdrop => BackdropEffect::Shader(material).into(),
    })
}

fn compile_on_worker(kind: Kind, backend: Backend, source: String) -> Result<LiveShaderArtifact, String> {
    let (send, receive) = mpsc::sync_channel(1);
    WorkerPool::native()
        .try_submit(
            WorkerQos::Utility,
            Box::new(move || {
                let artifact = octara_shader_compiler::compile(kind, backend, &source).map(|artifact| match artifact {
                    Artifact::Metal(source) => LiveShaderArtifact::msl(source),
                    Artifact::SpirV(words) => {
                        let entry = match kind {
                            Kind::Material => SpirVEntry::Material,
                            Kind::Backdrop => SpirVEntry::Backdrop,
                        };
                        // SAFETY: The shared compiler validated the renderer's exact SPIR-V fragment interface before emission.
                        unsafe { LiveShaderArtifact::spirv_unchecked(words, entry) }
                    }
                    Artifact::Wgsl(source) => LiveShaderArtifact::wgsl_callable(source),
                    Artifact::Hlsl(_) => unreachable!("native live shader backend selection"),
                });
                let _ = send.send(artifact);
            }),
        )
        .map_err(|_| "the shader compilation worker queue is full")?;
    receive.recv_timeout(Duration::from_millis(250)).map_err(|error| format!("shader compilation worker: {error}"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn compiles_warm_native_shader_edits_and_reports_invalid_source() {
        for (kind, source) in [
            (Kind::Material, "fn material(input: MaterialInput) -> vec4f { return vec4f(input.uv, 0.2, 1.0); }"),
            (
                Kind::Backdrop,
                "fn backdrop(input: BackdropInput, bg: texture_2d<f32>) -> vec4f { return textureLoad(bg, vec2i(input.pixel), 0); }",
            ),
        ] {
            for backend in [Backend::Metal, Backend::SpirV, Backend::Wgsl] {
                compile_on_worker(kind, backend, source.into()).unwrap();
                let elapsed = (0..3)
                    .map(|_| {
                        let start = Instant::now();
                        compile_on_worker(kind, backend, source.into()).unwrap();
                        start.elapsed()
                    })
                    .min()
                    .unwrap();
                eprintln!("warm {backend:?} {} shader compilation: {elapsed:?}", kind.name());
                assert!(elapsed <= Duration::from_millis(50), "warm {} shader compilation took {elapsed:?}", kind.name());
                let error = compile_on_worker(kind, backend, "fn broken() -> vec4f { return vec4f( }".into()).unwrap_err();
                assert!(error.contains(kind.name()) && error.contains("error:"), "{error}");
            }
        }
    }
}
