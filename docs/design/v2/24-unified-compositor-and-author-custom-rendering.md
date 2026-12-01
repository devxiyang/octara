# Spec 24 — Core Path Unification, Compositor Convergence & 4-Tier Author Custom Rendering

> **Design premise**: Zero historical baggage, zero compatibility shims, zero backend-specific lock-in in authoring APIs.  
> **Goal**: Collapse remaining fast/slow path bifurcations in `octara-pipeline` and `octara-render` into one canonical data model (`PaintChunk` + `CompositorTrack` + Chunk-Driven Dirty Presentation), purge residual `wgpu`-only custom paint debt, and provide framework authors with a clean **4-tier progressive custom rendering architecture** (from portable 2D vector canvas and zero-`naga` AOT shaders to direct Metal/Vulkan/DX12 escape hatches and fenced zero-copy 3D/video textures).

---

## 1. Remaining Core Architecture Debt Audited in `0.0.12`

Before scaling to `0.1.0` and beyond, five concrete structural seams must be retired cleanly rather than patched around:

1. **`&wgpu::Device`-coupled custom GPU rendering APIs**:
   - `render/octara-render/src/gpu/custom.rs` exposes `canvas`, `retained_canvas`, `backdrop`, and `transition` callbacks parameterized directly on `&wgpu::Device`.
   - On Apple's default `octara-render-metal` backend (`render/octara-render-metal/src/prepare.rs`), `Draw::Canvas` and `Draw::Backdrop` silently fall back to flat `Draw::Quad`.
   - `octara_render::plan::Material` uses a binary `native_msl: bool` switch instead of a multi-backend shader artifact descriptor.
2. **Duplicate `Canvas` naming**:
   - Authoring facade `octara::canvas` (`octara-model::Canvas` / `CanvasOp`) is portable 2D vector drawing across all four platforms + CPU reference + DST, while `octara_render::gpu::custom::canvas` is an incompatible `wgpu`-only GPU pass callback.
3. **`PaintScene` flattening & `ScrollFrame` fast/slow bifurcation**:
   - `octara-pipeline::paint::scene` already maintains an incremental `Arc<PaintNode>` tree, then flattens it into `Arc<[Part]>` and splits root encoding into `Part::ScrollFrame` (eligible for `SpatialTable`) vs. flat `Part` lists (full rebuild slow path). Downstream, `octara-render::plan` re-walks the flattened slice to reconstruct `SpatialTable`.
4. **Global `supports_damage` cliff**:
   - `render/octara-render-metal/src/prepare.rs` disables partial `DamageRect` rasterization for the entire window whenever `passes.len() > 1`, any `ExternalTexture` exists, or any custom `Material`/receipt exists — causing a blinking caret on a 5K window containing a video or frosted badge to trigger a full-screen redraw.
5. **Residual `std::rc::Rc` and monolithic core orchestrators**:
   - Remove the last `std::rc::Rc` in `render/octara-pipeline/src/paint/mod.rs` (bringing all core crates to `0 Rc`).
   - Decompose remaining 1,200–1,600 LOC monoliths (`layout/mod.rs`, `runtime/window.rs`, `tree/lib.rs`, `host-native/shell.rs`, `paint/mod.rs`, `paint/scene.rs`) into cohesive focused modules as each subsystem evolves.

---

## 2. Four Fast-Path / Slow-Path Unifications

Rather than maintaining separate codepaths for "ordinary" vs. "optimized" scenes, Octara converges on four universal invariants:

### 2.1 Universal `PaintChunk` + `SpatialTable` Scene Model
- **Invariant**: Every published scene is unconditionally a chunk manifest (`Vec<ChunkRef>`) backed by a `SpatialTable` (a static window with zero scrollports simply has row `0 = Identity`).
- **Unified operations**:
  - Scroll / Spring / FLIP / 3D tilt → update `SpatialTable` / `CompositorTrack` rows (**0 chunk rebuilds**).
  - Single badge/caret/row edit → bump `content_rev` on **1 `PaintChunk`** (`N - 1` sibling chunks reused verbatim).
  - Full resize / theme swap → bump `content_rev` on affected chunks.
- **Retired**: `Part::ScrollFrame` root special case and redundant `PaintScene::resting` full-scene flattening.

### 2.2 Unified `CompositorTrack` Table (`Scroll` + `Spring` + `FLIP` + `Transform3D` + `Opacity`)
- Currently `ScrollTrackPlacement`, `Translation` (layout motion), `NodeMotion` (visual opacity/transform), and `TransitionPaint` compose via four separate mechanisms inside `PaintScene`.
- **Unification**: Every animated spatial or opacity property binds to a dense **`CompositorSlot`** (`TransformSlot` + `OpacitySlot`) evaluated analytically at `DisplayPulse.target` under the `Valid Horizon` contract:
  - Inertial scroll fling, nonlinear rubber-band overscroll, Spring modal entrance, FLIP list-item reorder, and interactive 3D tilt are all pure analytic curves writing into the same GPU slot buffer — **0 main-thread Reactive/Layout wakeups** while in flight.

### 2.3 Chunk-Driven Dirty Presentation (Eliminating the Global `supports_damage` Cliff)
- Every `PaintChunk` and `CompositorSlot` reports its own dirty bounds delta each frame:
  - `ExternalTexture` chunks dirty only when their producer frame sequence advances;
  - `Backdrop` regions automatically inflate intersecting dirty rectangles by blur radius `r`;
  - Custom `ShaderMaterial` chunks participate in normal damage tracking unless marked time-animated (`uses_time = true`), in which case only that chunk's bounds dirty each frame.
- **Presentation decision** (works identically on Metal 3.2+, Vulkan 1.3, and DX12 SM 6.6):
  - Dirty area `< 60%` of viewport → scissored redraw into retained private backing + single fullscreen `Resolve` into `framebufferOnly = true` swapchain drawable;
  - Dirty area `≥ 60%` (full-screen scroll, animation, live resize) → direct-to-drawable render with **0 backing copy** and full hardware framebuffer compression (AFBC on Apple Silicon).

### 2.4 Unified Subtree-Parallel Layout & Text Pre-Shaping
- Generalize `VirtualList v2`'s background text pre-warming into a single **`Contain::LAYOUT` / `SlotOrigin` Subtree Scheduler** shared by virtual lists, large Markdown/code documents, `DataTable`s, and Live Resize (detailed in Spec 25).

---

## 3. Four-Tier Progressive Author Custom Rendering Architecture

Framework authors customize rendering at the exact abstraction level they need — with **zero forced `wgpu` dependency**, **zero runtime `naga` bloat**, and full compatibility with `PaintChunk` caching, `SpatialTable` scrolling, `DamageRect`, and DST receipts.

### Tier 1 — Declarative 2D Vector Canvas (`octara::canvas`)
- **Surface**: `el::canvas(|r, c: &mut Canvas| ...)` emitting portable `CanvasOp` primitives (paths, Bézier curves, gradients, clipped groups, styled text).
- **Execution**: Cached inside the owning `PaintChunk`; identical semantics across Metal, Vulkan 1.3, DX12, Web (DOM `<canvas>` / WebGPU), CPU Reference Renderer, DST, and vector PDF export.
- **Best for**: Charts, sparklines, waveforms, node-graph connectors, custom vector controls, printable diagrams.

### Tier 2 — Portable AOT Shaders (`ShaderMaterial` & `BackdropEffect`)
- **Replaces**: The `material_msl` vs. runtime `custom-wgsl` split.
- **Single-source AOT workflow (separate opt-in `octara-shader-macros` crate)**:
  1. `octara-macros` stays 100% `naga`-free so crates and apps that do not author custom shaders pay **zero** shader-compiler build cost. Authors who write custom shaders opt into **`octara-shader-macros`** (`octara_shader!`).
  2. Authors write **one** strictly typed WGSL fragment callable (`fn material(in: MaterialInput) -> vec4f` or `fn backdrop(in: BackdropInput, bg: texture_2d<f32>) -> vec4f`).
  3. At **compile time** (during `cargo check` / `cargo build`), `octara-shader-macros` validates the shader with actionable Rust diagnostics and emits **only the active target's** (`CARGO_CFG_TARGET_OS` / `CARGO_CFG_TARGET_ARCH`) payload embedded into the binary:
     - **Apple Silicon**: Validated MSL source (compiled once into `MTLBinaryArchive` at runtime);
     - **Linux / Android**: AOT SPIR-V `u32` words (`naga` `wgsl-in` + `spv-out` at compile time);
     - **Windows**: Validated HLSL source (compiled to DXIL via `dxc` during `octara bundle windows`, or cached via `ID3D12PipelineLibrary`);
     - **Web**: Validated WGSL source.
     - A Vulkan `SpirVModule` records both the validated words and the selected Octara fragment interface. The macro supplies this proof after compilation. Importers of separately compiled modules must uphold the Vulkan and Octara ABI requirements of the unsafe constructor.
  4. **Zero runtime `naga` and zero `wgpu`** in default native production binaries.
  5. **Full instanced batching**: Tier-2 materials run inside Octara's primary `PaintChunk` instanced pass — inheriting SDF rounded corners, antialiasing, cross-chunk clipping, `Depth16` Early-Z, `SpatialTable` zero-rebuild scrolling, and per-chunk damage tracking automatically.
  6. **Default DOM Web parity**: Built-in `Backdrop::Blur(r)` maps natively to CSS `backdrop-filter: blur(r)` on DOM Web; custom Tier-2 WGSL `ShaderMaterial` renders via opt-in WebGPU overlay when `--features webgpu` is enabled, or falls back deterministically to the author's declared CSS/Color fallback (recording `PaintOutcome::Fallback` in receipts) on pure DOM Web.
- **Best for**: Mesh gradients, animated glows, custom Liquid Glass refraction/dispersion, procedural noise/grain, custom transitions.

### Tier 3 — Custom Offscreen GPU Passes (`CustomPass` + Native Escape Hatch)
- **Replaces**: `&wgpu::Device`-coupled `octara_render::gpu::custom::{canvas, retained_canvas, backdrop, transition}`.
- **Two clean layers**:
  1. **Backend-agnostic `CustomPass` descriptor (`Volatile` | `Retained`)**:
     - Octara owns target allocation (`RGBA16Float`), residency, synchronization barriers, `PaintInput` versioned retention cache (unchanged `Arc<T>` skips re-execution), and composition back into the UI tree with rounded clipping and opacity.
     - Portable CPU/DST fallback receipt (`PaintOutcome::Rendered | Fallback`) guarantees deterministic testing even in headless environments.
  2. **Zero-wrapper Native Escape Hatch (`NativePassEncoder`)**:
     - Advanced authors opt into native backend traits receiving the live, in-frame hardware command stream directly:
       - **Apple Silicon**: `MTLDevice`, `MTLCommandBuffer`, `MTLRenderCommandEncoder` / `MTLComputeCommandEncoder` (unlocking Metal Tile Shaders, Mesh Shaders, and Compute);
       - **Linux / Android**: `ash::Device`, `vk::CommandBuffer`, timeline sync points;
       - **Windows**: `ID3D12Device`, `ID3D12GraphicsCommandList`;
       - **Web (`webgpu`)**: `wgpu::Device` / `wgpu::CommandEncoder`.
     - Zero `wgpu` translation overhead on native platforms.
- On Linux, `octara_render_vulkan::VulkanPassEncoder` receives the active command buffer, an `RGBA16Float` target in `GENERAL` layout, and the frozen paint input. The callback can use `VulkanPass::render` to open dynamic rendering over the target. Retained outputs are reusable after submission and remain alive while queued frames sample them.
- **Best for**: Custom GPU vector engines, FFT/audio spectrograms, compute particle systems, custom image/color-grading pipelines.

### Tier 4 — Zero-Copy External Textures & 3D Engine Interop (`ImageSource::External`)
- Upgrades `0.0.11`'s `ExternalTextureHandle` with **explicit cross-queue GPU fence synchronization** so external producers (3D engines, video decoders, cameras) run asynchronously at 120 Hz without stalling Octara's UI queue:
  - **Apple Silicon**: `IOSurface` / `CVPixelBuffer` / `MTLTexture` + **`MTLSharedEvent`** (`wait_value` / `signal_value`);
  - **Linux / Android**: `dma_buf` / `AHardwareBuffer` + **Vulkan Timeline Semaphore / `sync_file` FD**;
  - **Windows**: `DXGI` Shared Handle + **`ID3D12Fence`**;
  - **Web**: `<canvas>` / `OffscreenCanvas` / `VideoFrame`.
- Composites directly inside Octara's `PaintChunk`, `SpatialTable`, `Transform3D`, rounded clipping, and Liquid Glass overlay passes with **0 CPU copies**.
- The Linux Vulkan import accepts a packed single-plane image with a supported DRM modifier. Supply an exported opaque timeline file descriptor for the producer's readiness point. An optional separate timeline signals retirement after the last handle and graphics lease drop. Rotate immutable image generations when producing live frames. [Vulkan modifier layouts](https://docs.vulkan.org/refpages/latest/refpages/source/VkImageDrmFormatModifierExplicitCreateInfoEXT.html), [Vulkan semaphore file descriptors](https://docs.vulkan.org/refpages/latest/refpages/source/VkImportSemaphoreFdInfoKHR.html)

---

## 4. Migration & Zero-Legacy Retirement Rules

Consistent with Octara's zero-backwards-compatibility premise:
1. When Tier-2 AOT `ShaderMaterial` and Tier-3 `CustomPass` land, **delete** the old `&wgpu::Device` `octara_render::gpu::custom::{canvas, retained_canvas, backdrop, transition}` entrypoints and `Material::native_msl` flag outright (zero deprecated wrappers).
2. When `PaintChunk` + `CompositorTrack` land, **delete** `Part::ScrollFrame` special-casing, `PaintScene::resting` full-scene flattening, and the global `supports_damage` opt-out cliff outright.
3. Keep `core/octara-model` 100% backend-free: `PaintProgram` carries typed opaque descriptors (`ShaderArtifact`, `CustomPassSpec`), while backend crates downcast strictly within Layer 3 (`tools/check_layers.py` unchanged).
