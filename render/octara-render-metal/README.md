# octara-render-metal

The native Metal renderer for Octara on macOS and iOS. It encodes device-independent
plans from `octara-render` into a caller-owned Metal command buffer. The Octara
native host selects it by default on Apple platforms.

The renderer supports retained damage, projective layers, material and backdrop
shaders, native offscreen passes, and direct sampling of Metal textures, IOSurfaces,
and supported packed RGB Core Video pixel buffers. See the host setup and compositor
design in the [Octara guide](https://github.com/octoii-works/octara/blob/main/docs/start-here.md)
and the [Octara architecture overview](https://github.com/octoii-works/octara/blob/main/docs/ARCHITECTURE.md).

The frame graph orders the root, isolated layers, backdrop filters, crossfades,
and output transfers. Native sRGB windows keep a four-byte-per-pixel root backing.
After a partial update, Metal copies the complete backing to the rotating drawable.
Opaque sRGB frames use a format-preserving blit. Transparent sRGB frames resolve
only the changed regions before the blit. A caller-supplied framebuffer-only
drawable uses a render transfer when it cannot receive a blit.

Use `octara_shader_macros::octara_shader!` to validate WGSL at build time and embed a
Metal artifact for `ShaderMaterial` or `BackdropEffect::Shader`. The default renderer
has no runtime WGSL compiler or wgpu dependency. The opt-in `wgpu` feature enables
parity checks against the portable renderer.

Bind a `MetalPassEncoder` to a `CustomPass` to record native render or compute work.
This example takes a pipeline for `MetalPass::FORMAT` whose vertex function emits a
fullscreen triangle from the vertex ID and whose fragment function writes premultiplied
linear-sRGB pixels.

```rust
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::{MTLPrimitiveType, MTLRenderCommandEncoder, MTLRenderPipelineState};
use octara::{CustomPass, CustomPassMode, El, PaintInput, Styled, el, rgb};
use octara_render_metal::MetalPassEncoder;

fn native_fill(pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>) -> El {
    let pass = CustomPass::new(CustomPassMode::Retained).with_backend(MetalPassEncoder::new(move |pass| {
        pass.render(|encoder| {
            encoder.setRenderPipelineState(&pipeline);
            // The vertex shader uses IDs 0 through 2 and needs no vertex buffer.
            unsafe { encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3) };
            Ok(())
        })
    }));
    el().size(64).bg(rgb(0x315175)).paint(pass, PaintInput::default())
}
```

Octara clears the offscreen texture to transparent and composites it with the box's
clip and opacity. Retained passes reuse matching output for the same mount and frozen
inputs. Use `PaintInput::with_data` to publish a new immutable version. The view's
ordinary background and border supply fallback paint when the pass cannot run.

Licensed under either the [MIT License](LICENSE-MIT) or the
[Apache License, Version 2.0](LICENSE-APACHE), at your option.
