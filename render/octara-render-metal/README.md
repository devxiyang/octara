# octara-render-metal

Octara's native renderer for Apple7 or later GPUs on macOS 15.4 and iOS 18.4 or later. The build compiles the core shader library with the Xcode Metal compiler and embeds the resulting metallib.

Create one shared `GpuContext` per device and a `WindowGpuState` for each display or offscreen stream. Supply logical-pixel primitives through `octara_render::pages::GpuScene`. The display encoder records a single render pass with memoryless depth into an open command buffer from the shared context. Update the scale through `FrameParameters` when the window moves to a display with a different pixel ratio.

Use `capture` for top-to-bottom RGBA readback. Resource imports support Metal texture views, IOSurface, and packed Core Video buffers. The hardware and shared scene contract are defined in the [GPU-driven architecture](../../docs/GPU_DRIVEN_ARCHITECTURE.md).

Licensed under either the [MIT License](LICENSE-MIT) or the [Apache License, Version 2.0](LICENSE-APACHE), at your option.
