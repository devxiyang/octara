# Octara Direct WebGPU Architecture Specification

> **Architectural Mandate:**
> **Zero backward compatibility. Zero legacy code. Zero shims.**
>
> Octara's WebGPU renderer eliminates the heavy `wgpu` abstraction layer in WebAssembly and speaks directly to the browser's native WebGPU API via `web-sys` (`GPUDevice`, `GPUQueue`, `GPUBindGroup`, `GPURenderBundle`, `OffscreenCanvas`). It reuses the exact `#[repr(C)]` POD concepts from [`docs/GPU_DRIVEN_ARCHITECTURE.md`](./GPU_DRIVEN_ARCHITECTURE.md) while **never constraining or compromising the native Metal 3.2 / Vulkan 1.3 engine**.

---

## 1. Design Principles & Browser Execution Floor

### 1.1 Why Drop `wgpu` on Web?
Routing browser WebGPU calls through `wgpu` inside `hosts/octara-host-web` adds **1.5–3 MB** of unnecessary WASM binary weight, an extra validation/translation layer on top of the browser's own Dawn/WebKit validator, and coupling to desktop-oriented abstractions. Calling the browser's native WebGPU bindings directly via `web-sys`:
- Cuts WASM payload size dramatically;
- Eliminates intermediate Rust wrappers between `GpuScene` pages and `queue.writeBuffer` / `pass.drawIndirect`;
- Unlocks browser-native primitives directly (`OffscreenCanvas` worker transfer, `importExternalTexture` zero-copy video, `GPURenderBundle`).

### 1.2 Mandatory Browser Floor (Zero WebGL Fallback)
- **WebGPU Engine Floor**: Modern WebGPU-capable browsers (Chrome/Edge, Safari, Firefox with WebGPU enabled) supporting storage buffers (`var<storage, read_write>`), `depth16unorm`, `drawIndirect`, `GPURenderBundle`, `OffscreenCanvas` in Dedicated Web Workers, and `importExternalTexture`.
- **Zero WebGL1 / WebGL2 / Canvas2D Fallback inside the GPU Engine**: Browsers without WebGPU stay cleanly on `octara-host-web`'s incremental DOM projection host — no legacy WebGL renderer is maintained.
- **Optional Feature Upgrades (Zero Architectural Divergence)**:
  - `shader-f16` → enables WGSL `enable f16;` for 2x fragment ALU throughput on Apple Silicon and modern GPUs.
  - `subgroups` → enables WGSL `enable subgroups;` (`subgroupBallot`, `subgroupExclusiveAdd`) in Stage 2 compaction; falls back cleanly to a 6-step `var<workgroup>` Blelloch scan across 64-thread workgroups when absent.
  - `timestamp-query` → enables optional stage timing for `GpuProfilerHook`.

### 1.3 Two Upper Hosting Modes on One Engine

| Mode | Target Workloads | How It Works |
| :--- | :--- | :--- |
| **Default: Hybrid Mode (DOM + WebGPU Canvas Islands)** | Standard Web apps, docs, forms, dashboards, streaming interfaces | Regular UI, SEO, password managers, browser accessibility, native IME, and system selection use `octara-host-web`'s incremental DOM host. High-density or custom-rendered regions (canvases, charts, 4B-cell code views, custom shaders, video effects) mount direct `OffscreenCanvas` WebGPU islands. |
| **Opt-In: Full-Canvas Mode (100% GPU-Driven Web App)** | Creative tools, infinite canvases, cross-platform apps prioritizing pixel-identical output across macOS/iOS/Linux/Web | The entire viewport is owned by the unified WebGPU `GpuScene` engine (`2 x drawIndirect` + `GPURenderBundle`), paired with a minimal hidden `<textarea>` for native IME/clipboard and a lightweight semantic ARIA mirror tree. |

---

## 2. System Topology (`OffscreenCanvas` Worker + Direct `web-sys` WebGPU)

```mermaid
flowchart TB
    subgraph Main["Browser Main Thread (WASM — octara-host-web)"]
        App["Octara Runtime + Tree + Incremental DOM (Hybrid)\nLightweight Local WorldSpatial / Track Eval (Sync Hit-Test & ARIA)\nDirty 64-Prim Page Writer"]
        IME["Hidden Textarea (Full-Canvas IME/Clipboard)\nNative DOM Events & ResizeObserver"]
    end

    subgraph IPC["Zero-Jank Transport"]
        Ring["SharedArrayBuffer Ring (COOP/COEP)\nor Transferable ArrayBuffer postMessage\n(Dirty 64-Prim Pages + 128B WebSceneRoot Scalars)"]
    end

    subgraph Worker["Dedicated Web Worker (OffscreenCanvas + Direct web-sys WebGPU)"]
        Ctx["Persistent GPU Buffers + Static GPUBindGroup (Slots 0..7)\nPaged texture_2d_array Atlas + External Video Textures"]
        S1["Stage 1 & 1.5 [WGSL Compute @workgroup_size(64)]\nMotion Tracks · WorldSpatial Propagation · Anchors · Scrollbars\nGPU Parallel Resize Word-Wrap · 4B Code Grids · Selections"]
        S2["Stage 2 [WGSL Compute @workgroup_size(64) = 1 PrimPage]\nFine Clip Cull · Auto Opaque-Core Split\nOrder-Preserving Prefix Sum (subgroups or 6-step workgroup scan)\nWrites VisibleOpaque[], VisibleAlpha[], and 2 DrawIndirectArgs"]
        S3["Stage 3 [On-Demand GPU Text & Media]\nGPU Self-Rasterized r8unorm Glyph Atlas from CurveBuf\nMipmaps & Color Transforms"]
        S4["Stage 4 [Single Render Pass — 2 drawIndirect Calls / GPURenderBundle]\ndepth16unorm (clear + discard) Early-Z\nDraw 1: Opaque Front-to-Back (drawIndirect)\nDraw 2: AlphaUber Back-to-Front (drawIndirect, f16, Erf Shadows, Slug Curves)\nOptional Half-Res Dual Kawase Backdrop Blur"]
    end

    App --> Ring --> Ctx
    IME --> App
    Ctx --> S1 --> S2 --> S3 --> S4
    S4 -->|"Worker requestAnimationFrame"| Out["OffscreenCanvas Swapchain"]
```

---

## 3. Respecting the Four Browser Sandbox Boundaries

WebGPU differs from native Metal 3.2 / Vulkan 1.3 in four fundamental browser-enforced constraints. Each is solved cleanly without distorting `octara-render`'s core POD definitions:

### 3.1 No 64-bit GPU Pointers (No BDA) → Static Persistent `GPUBindGroup`
- **Constraint**: Browser sandboxing prohibits raw 64-bit device pointers (`u64 gpuAddress`).
- **Solution**: Allocate fixed-layout persistent `GPUBuffer`s (`PageHeaders`, `PagePayloads`, `PageDescs`, `PageOrder`, `SpatialNodes`, `Tracks`, `WorldSpatial`, `CurveBuf`, `GlyphTable`, `VisibleLists`, `IndirectArgs`) and bind them **once** into two static `GPUBindGroup`s (rebuilt only on rare buffer growth).
- **Per-frame CPU → GPU cost**:
  - Dirty page edits call `queue.writeBuffer(buf, page_byte_offset, dirty_slice)` strictly for mutated 64-prim pages;
  - Steady scroll, hover, and animation frames call `queue.writeBuffer(scene_root_uniform, 0, &web_scene_root)` (**128 bytes total**), transferring zero primitive data across browser processes.

### 3.2 No Unlimited Bindless Texture Arrays → Paged `texture_2d_array` + `texture_external`
- **Constraint**: Cross-browser unbounded bindless texture arrays are not universally available.
- **Solution**:
  - Images, avatars, and icons are packed into a shelf-allocated **`texture_2d_array`** (`2048x2048 rgba8unorm-srgb`, growing by slices on demand) and addressed via `(layer: u16, uv_rect)` inside primitive payloads — preserving full batching across hundreds of avatars without bind-group breaks;
  - Video and camera feeds use **`device.importExternalTexture({ source: HTMLVideoElement })`** (`texture_external`) for zero-copy hardware-decoded sampling directly in WGSL.

### 3.3 No Synchronous UMA Readback (`mapAsync` Is Async) → Dual-Eval Local Hit-Test
- **Constraint**: Even on unified-memory Apple Silicon, WASM runs in the renderer process while the GPU runs in a separate browser GPU process. `GPUBuffer.mapAsync()` is an asynchronous Promise requiring a `MAP_READ` staging copy and at least 1–2 frames of latency.
- **Solution**: Never stall or await `mapAsync` for pointer hit-testing or ARIA geometry. The WASM main thread retains a tiny synchronous evaluator for `SpatialNode` / active scroll & spring offsets (only for containers/anchors, costing microseconds) to serve instant click hit-testing and accessibility queries, while the GPU autonomously computes the full scene for rendering.

### 3.4 No GPU-Encoded ICB & No Tile Shaders → `2 x drawIndirect` + `GPURenderBundle`
- **Constraint**: WebGPU cannot switch `GPURenderPipeline` states inside a Compute shader (`MTLIndirectCommandBuffer`) and does not expose Apple Silicon `[[color(0)]]` Programmable Blending or `imageblock` Tile Shaders.
- **Solution**:
  - **Only 2 Indirect Draws for the Entire Scene** (minimizing WASM ↔ GPU-process IPC):
    1. **Draw 1 — `Opaque` (Front-to-Back, `pass.drawIndirect(indirect_buf, 0)`)**: Writes `depth16unorm` (`loadOp: "clear"`, `storeOp: "discard"`, allowing Apple Silicon Dawn/WebKit backends to keep depth on-chip via `MTLStoreActionDontCare`), `blending = disabled`. Hardware Early-Z discards all occluded background/text/shadow pixels.
    2. **Draw 2 — `AlphaUber` (Back-to-Front, `pass.drawIndirect(indirect_buf, 16)`)**: Read-only depth test (`depthWriteEnabled: false`, `depthCompare: "less"`). A tight, coherent `f16` WGSL uber-fragment dispatches `RoundedQuad`, `AnalyticShadow` (10-instruction Erf), `GlyphPrim`, and `AnalyticCurve` (Slug quadratic Beziers) in exact painter's order in **1 single indirect draw call**.
  - **Pre-Recorded `GPURenderBundle`**: Because the bind groups and 2 `drawIndirect` commands never change across scroll/animation frames, the entire Stage 4 render pass can be pre-recorded once into a `GPURenderBundle` and replayed with a single `pass.executeBundles([bundle])`!
  - **Backdrop Blur**: Uses half/quarter-resolution ping-pong Dual Kawase render targets on demand (zero cost when no blur primitive is visible).

---

## 4. Shared `octara-render` Integration & Cargo Boundary

- **`octara-render`** stays 100% pure Rust POD ABI + Uniform 64-Prim Page Pool + offline `CurveBuf` builder (`wasm32-unknown-unknown` compatible, **zero `wgpu` dependency**).
- **`hosts/octara-host-web/Cargo.toml`**:
  - Remove `octara-render/wgpu` and drop `wgpu` completely from Web targets;
  - `[features] webgpu = ["dep:octara-render", "web-sys/Gpu", "web-sys/GpuAdapter", ...]` enables direct `web-sys` WebGPU bindings + `OffscreenCanvas` worker modules.
- **WGSL ABI Header Generation**: `octara-render`'s `build.rs` emits `gpu_scene_abi.wgsl` alongside `gpu_scene_abi.metal.h` and `gpu_scene_abi.glsl`, bound to the same `GPU_SCENE_ABI_VERSION` layout hash.

---

## 5. Public WebGPU Extension Hooks

Aligned with [`docs/GPU_DRIVEN_ARCHITECTURE.md`](./GPU_DRIVEN_ARCHITECTURE.md) Section 7, `octara-host-web` exposes matching general-purpose WebGPU extension hooks:
1. **`WebGpuComputeExtension`**: Injects WGSL compute pipelines into `PreCull` (Stage 1.5) or `PreRender` (Stage 3), sharing the persistent `GPUBindGroup` and active `GPUCommandEncoder`.
2. **`WebGpuMaterialExtension`**: Registers WGSL fragment pipelines keyed by `MaterialId` for custom visual materials inside Stage 4.
3. **`WebGpuProfilerHook`**: Uses WebGPU `timestamp-query` when supported and attached to report per-stage GPU microsecond timings and page-pool stats.

---

## 6. Execution Schedule & Verification Gates

WebGPU direct implementation starts **after** Native Metal 3.2 & Vulkan 1.3 Phases 1–4 lock down `octara-render`'s final `GpuScene` ABI:

1. **Web Phase W1 — Strip `wgpu` & Direct `web-sys` Engine Core**: Delete legacy `wgpu` glue in `hosts/octara-host-web/src/gpu.rs`, wire `web-sys` `Gpu*` bindings + `OffscreenCanvas` worker + static `GPUBindGroup` + `2 x drawIndirect` + `GPURenderBundle` + `texture_2d_array` atlas + `importExternalTexture`.
2. **Web Phase W2 — WGSL Compute Pipeline & GPU Text**: Port Stage 1, 1.5, 2, and 3 WGSL kernels (`subgroups` + `workgroup` scan fallback, GPU self-rasterized `r8unorm` Glyph Atlas, Slug quadratic Bezier curves, parallel resize word-wrap).
3. **Web Phase W3 — Hybrid Islands & Full-Canvas Mode**: Wire Hybrid DOM + embedded `OffscreenCanvas` WebGPU islands and opt-in Full-Canvas mode with hidden `<textarea>` IME/clipboard + semantic ARIA mirror.

### Hard Verification Gates
- Zero `wgpu` references in `hosts/octara-host-web`:
  ```sh
  ! git grep -n '\bwgpu\b' -- hosts/octara-host-web
  ```
- `python3 tools/check_layers.py` passes (every non-test `.rs` file in `hosts/octara-host-web` `<= 600` lines).
- `cargo check --target wasm32-unknown-unknown -p octara-host-web` and `--features webgpu` pass with zero warnings under `cargo clippy -- -D warnings`.
- Headless Chromium WebGPU integration tests verify Hybrid island rendering, Full-Canvas parity, `OffscreenCanvas` worker responsiveness, and zero-copy `HTMLVideoElement` external texture sampling.
