# octara-shader-macros

Opt in to compile WGSL materials and backdrop effects for the application's target.
The macro validates the callable and emits a single `ShaderArtifact` during the
Rust build. The regular `octara-macros` crate has no shader compiler dependency.

```rust
use octara::prelude::*;
use octara_shader_macros::octara_shader;

const RAMP: ShaderArtifact = octara_shader!(
    material,
    r#"
    fn material(input: MaterialInput) -> vec4f {
        return vec4f(input.uv, input.params.x, 1.0);
    }
    "#
);

fn swatch() -> El {
    el().size(96).rounded(12).bg(rgb(0x243147))
        .paint(ShaderMaterial::new(RAMP), PaintInput::from([0.45, 0.0, 0.0, 0.0]))
}
```

`MaterialInput` supplies normalized `uv`, four `params`, and `time` in seconds.
Use `ShaderMaterial::animated()` to use the sampled clock. Octara handles clipping,
rounded coverage, source-over compositing, and the box's fallback paint.

Use `octara_shader!(backdrop, "...")` for
`fn backdrop(input: BackdropInput, bg: texture_2d<f32>) -> vec4f` and wrap the artifact
in `BackdropEffect::Shader`. The input adds `pixel`, the position relative to the
cropped background texture. The background is premultiplied linear RGBA and both
callables return straight linear RGBA.

Metal consumes MSL and caches its pipeline states in binary archives. The macro
emits SPIR-V on Linux, Windows, and Android, and WGSL on WebAssembly, where the
browser host executes WGSL directly via WebGPU (`web-sys`). An unsupported artifact or
a backdrop that would have to sample the DOM uses the styled fallback and reports
that outcome.

Native debug inspection sessions with the `octara-inspect/live-shaders` feature
can replace either callable on a mounted node over `AgentCommand::LivePatch`.
The inspector validates and translates the WGSL on the native worker pool.
Invalid WGSL leaves the node untouched. If the GPU driver rejects a translated
shader, the renderer keeps drawing with the previously prepared program.
