# Spec 23 — Incremental `PaintChunk` Renderer, 120 Hz Native Hardware Ceilings & Direct GPU Backends

> **Design premise**: Zero historical baggage, zero compatibility shims, zero legacy GPU API fallbacks.  
> **Performance target**: **Locked 120 Hz (`8.33 ms` end-to-end frame budget)** across complex, real-world interactive UIs (virtualized chat streams, markdown documents, dense data tables, real-time frosted glass, and live window resize) on **macOS (15.4+)**, **iOS (18.4+)**, and **Linux (Vulkan 1.3)**.  
> **Native GPU principle**: Eliminate `wgpu` translation overhead and validation indirection on Tier-1 native platforms by driving hardware directly through thin, device-specific encoders (`octara-render-metal`, `octara-render-vulkan`, and later `octara-render-dx12`) fed by one shared device-free planner (`octara-render::plan`). Reserve `wgpu` strictly for opt-in WebGPU on the Web and optional parity verification.

---

## 1. Zero-Legacy Hardware Floor & Empirical `0.0.12` Baseline

### 1.1 Locked Hardware & OS Floor Matrix
Octara strictly locks modern hardware baselines across every platform so all three native GPU backends converge on **one unified architecture** built on bindless texture and resource indexing, a persistent `FrameRing`, GPU `ChunkHeader` dispatch, and AOT-compiled shaders (zero runtime `naga`, zero legacy descriptor-set churn, zero OpenGL/GLES/D3D11/Intel-Mac compatibility paths).

| Platform | OS Floor | GPU Hardware Floor | Unconditionally Enabled Capabilities | Eliminated Legacy Paths |
| --- | --- | --- | --- | --- |
| **macOS** | **macOS 15.4+** | **Apple Silicon only** (`MTLGPUFamily::Apple7+`, M1+) | 100% UMA (`StorageModeShared` zero-copy), 100% TBDR (`Memoryless`, Tile Shaders / Imageblocks / Programmable Blending), `MTLResidencySet`, AFBC `framebufferOnly = true`, `MTLBinaryArchive` | Intel Mac discrete GPUs, `StorageModeManaged` / `synchronizeResource`, non-TBDR depth fallbacks |
| **iOS** | **iOS 18.4+** | **A14+** (`MTLGPUFamily::Apple7+`) | Identical Apple Silicon Metal 3.2+ pipeline as macOS (only `#[cfg(target_abi = "sim")]` retains Simulator private depth) | Pre-A14 GPUs, pre-18.4 fallbacks |
| **Linux** | Modern Wayland / X11 | **Vulkan 1.3** (Mesa 22+ RADV/ANV/NVK, NVIDIA 515+) | `VK_KHR_dynamic_rendering`, `VK_KHR_synchronization2`, Timeline Semaphores, BDA (`VK_KHR_buffer_device_address`), Bindless Descriptor Indexing, `VK_EXT_present_timing`, `dma_buf`, AOT SPIR-V | `VkRenderPass`/`VkFramebuffer` boilerplate, Vulkan 1.0/1.1, OpenGL/GLES/EGL, default `wgpu`/`naga` |
| **Web** | Evergreen ES2022 | Wasm (+ opt-in browser WebGPU) | Thin JS/WebGPU bindings (`wgpu [std, web, webgpu, wgsl]`) | WebGL1/WebGL2, `wgpu-core`/`naga` in Wasm |
| **Windows** *(0.2.0)* | **Windows 11** | **DX12 FL 12_1 + SM 6.6** | `ResourceDescriptorHeap` (Bindless), Enhanced Barriers, DirectComposition, AOT DXIL | D3D11, OpenGL, DXBC/FXC, Windows 10 paths |
| **Android** *(0.2.0)* | **Android 13+ (API 33+)** | **Vulkan 1.3** | Shared `octara-render-vulkan` + `AHardwareBuffer` zero-copy | OpenGL ES 3.x, pre-API-33 surface shims |

### 1.2 Empirical `0.0.12` Baseline & Why a New Architecture Tier Is Required

`Octara 0.0.12` achieved zero-rebuild GPU scrolling (`SpatialTable`) and eliminated glyph-atlas thrashing (`SourceCache::new_shared()`). On Apple M4 hardware (120 Hz ProMotion, `8.33 ms` budget), real measurements split frames into two sharply different regimes:

| Frame Class | Main CPU | Render Prepare + Encode | GPU Execution | Total | 120 Hz Headroom |
| --- | --- | --- | --- | --- | --- |
| **Retained spatial scroll frame** (~90% of scroll frames) | `~0.1 ms` | `~0.4 ms` | `~3.1 ms` | **`~3.6 ms`** | Comfortable (`4.7 ms` slack) |
| **Scene rebuild frame** (1 virtual row mounts, 1 caret/badge updates) | `1.5–2.5 ms` | **`5.0–6.3 ms`** | `3.1–3.9 ms` | **`~9.5–11.5 ms`** | **Over 8.33 ms budget** |
| **AppKit live resize** (60 Hz external display, `0.0.11` `d8b0d87`) | Sync layout + re-wrap | Per-frame allocs + full blit | Transactional sync | **`21.36 Hz`** (`50 ms` max gap) | **Open target** |

### Exact `0.0.12` Bottleneck Breakdown on Rebuild Frames
1. **Whole-scene instance replanning (`plan_frame_spatial`: `1.23–1.62 ms`, `schedule_pass`: `0.98–1.36 ms`, `resolve`: `0.58–0.73 ms`)**: Mounting a single virtual row or updating a single badge rebuilds the entire scene's `Instances`, `ClipStack`, opaque cores, and `DrawSegment`s from scratch.
2. **Unculled overscan geometry (`4,662` median instances vs `1,118` visible)**: Offscreen virtualized rows kept resident for instant scroll-in currently enter `plan_frame_spatial` and GPU vertex/fragment pipelines (`4.2×` wasted instances).
3. **Per-frame `HashMap<GlyphKey>` lookup & pinning (`atlases.prepare`: `1.33–1.62 ms` even at `0 B` upload)**: Every rebuild re-hashes every glyph key in the scene into the atlas residency table.
4. **Per-frame `MTLBuffer` allocation (`DrawBuffers::new`: `0.17–0.46 ms`)**: `render/octara-render-metal/src/prepare.rs` allocates up to 11 fresh `MTLResourceOptions::StorageModeShared` buffers per rebuild frame (`draws`, `quads`, `shadows`, `images`, `glyphs`, `glyph_draws`, `glyph_clips`, `gradients`, `materials`, `clips`, plus per-pass `globals`).
5. **Mandatory full-screen blit & disabled AFBC (`metal_backend.rs` + `target.rs`)**: `CAMetalLayer.setFramebufferOnly(false)` disables Apple Silicon lossless framebuffer compression (AFBC) on the swapchain drawable and forces `Surface::transfer` to allocate a separate `resolved` private texture and execute a full-screen `copyFromTexture` blit on *every* frame — even `Raster::Full` scroll frames (~62 MB extra traffic per frame at 3456×2234 Retina = **7.4 GB/s** at 120 Hz).
6. **Cold-start runtime MSL compilation (`pipeline.rs`)**: `Pipelines::new` compiles MSL source strings at runtime (`newLibraryWithSource`) and constructs `MTLRenderPipelineState` lazily without an `MTLBinaryArchive` or precompiled `.metallib`.
7. **Unimplemented GPU `backdrop-filter` (`prepare.rs`)**: `Draw::Backdrop` currently falls back to a flat `Draw::Quad`.
8. **Linux `wgpu` indirection**: Default Linux builds still execute through `wgpu-core` + `wgpu-hal` + runtime `naga` WGSL→SPIR-V translation, adding per-frame validation overhead and blocking direct access to Vulkan 1.3 `VK_EXT_present_timing`, `VK_EXT_external_memory_dma_buf`, timeline semaphores, and persistent ring arenas.

### Target `0.0.14+` 120 Hz Frame Budget (Apple M-series / A-series & Modern Linux GPUs)

| Stage | Target Ceiling (Rebuild Frame) | Target Ceiling (Scroll Frame) |
| --- | --- | --- |
| Main thread (`Ingress → React → Commit → Project`) | `≤ 1.5 ms` | `≤ 0.2 ms` |
| Render worker (`ChunkPlanCache` + generational glyph handles + ring copy) | `≤ 0.8 ms` | `≤ 0.2 ms` |
| GPU execution (visible chunks + TBDR depth/glass + zero-blit AFBC present) | `≤ 2.2 ms` | `≤ 1.5 ms` |
| **Total end-to-end** | **`≤ 4.5 ms`** (`3.8 ms` slack under `8.33 ms`) | **`≤ 1.9 ms`** |

---

## 2. Part I — Incremental Retained `PaintChunk` Pipeline (`octara-pipeline` → `octara-render::plan`)

### 2.1 Chunk Isolation Boundaries
`PaintCompiler` partitions the scene into immutable, content-addressed **`PaintChunk`** units at natural isolation boundaries already tracked by the ECS:

1. **Virtual viewport slots** (`SlotOrigin` nodes under `VirtualExtent`).
2. **Explicit paint containment subtrees** (`Contain::PAINT`).
3. **Scrollport content roots & fixed chrome/overlay layers**.
4. **Isolated opacity / `Transform3D` / `backdrop-filter` subtrees**.

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ChunkId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ChunkKey {
    pub id: ChunkId,
    pub content_rev: u64,
    pub scale_bits: u32,
}

pub struct PaintChunk {
    pub id: ChunkId,
    pub content_rev: u64,
    pub local_bounds: Rect,
    pub spatial_id: u32,
    pub feature_mask: u32, // HAS_BACKDROP | HAS_EXTERNAL | HAS_MATERIAL | HAS_3D | HAS_OVERLAPPING | HAS_REVEAL | USES_TIME
    pub parts: Arc<[Part]>,
}
```

- **1-Cycle Bitmask Short-Circuiting**: Extending `octara-tree`'s `NodeCore.style_bloom` philosophy, `PaintChunk.feature_mask` is stamped once when built so pass planning, damage tracking, backdrop segmentation, and group-opacity isolation test `(chunk.feature_mask & FLAG) != 0` in 1 CPU cycle without walking items.

When one row mounts or one cell's text/badge updates, `PaintCompiler` increments **only** that chunk's `content_rev` and re-emits the lightweight chunk manifest (`Vec<ChunkRef>`). Unchanged sibling chunks reuse their `Arc<[Part]>` and cached GPU-ready instance slices without re-running `plan_frame_spatial`, `resolve`, or `schedule_pass`.

### 2.2 `ChunkPlanCache` & Viewport Culling (`4.2×` Instance Reduction)
`octara-render::plan` introduces a device-free **`ChunkPlanCache`** keyed by `ChunkKey`:
- Each cached entry stores its pre-planned `ChunkInstances` (quads, shadows, images, glyphs, local clip nodes, opaque cores, and local painter-order rank count `rank_span: u32`).
- **Pre-schedule culling**: Before building `DrawSegment`s, the planner transforms each chunk's `local_bounds` by its active `SpatialTable` offset and culls against `viewport.inflate(cull_margin)` (where `cull_margin` defaults to `0.5 × viewport_extent` along the active scroll axis for instant zero-stall scroll-in, or `0 px` on idle). Offscreen overscan rows stay resident in `ChunkPlanCache` (CPU memory) without entering the GPU draw list (`4,662 → ~1,100` active instances on M4).
- **Eviction (Redis-style Sampled / Budgeted LRU)**: Never collect and sort the entire cache table on a single frame. When exceeding the resident byte/record cap, evict via bounded approximate LRU sampling capped per frame (`≤ 0.15 ms` or fixed `K` entries) so 120 Hz p99 tail latency stays flat.

### 2.3 Cross-Chunk Clipping & Painter-Order Depth Invariance
Cached chunks MUST NOT require re-packing their instance bytes when sibling chunks mount, unmount, or change height. Spec 23 enforces two invariants:

1. **GPU `ChunkHeader` Table**:
   Every active visible chunk receives a compact 32-byte `ChunkHeader` uploaded into the per-frame ring buffer:
   ```rust
   #[repr(C)]
   #[derive(Clone, Copy, Pod, Zeroable)]
   pub struct ChunkHeader {
       pub rank_base: u32,       // Global painter-order depth offset for this chunk
       pub spatial_slot: u32,    // Row index in SpatialTable
       pub ancestor_clip: u32,   // Index into global ancestor ClipNode chain (NO_CLIP if none)
       pub flags: u32,           // Backdrop/layer flags
       pub clip_rect: [f32; 4],  // Intersected ancestor axis-aligned clip in target space
   }
   ```
   - Each instance inside a cached chunk stores a **chunk-local rank** `local_rank: u32` and a **chunk-local clip index**.
   - In the vertex shader, global depth is computed on the fly as `(chunk.rank_base + inst.local_rank) / total_ranks`, preserving exact front-to-back opaque `Depth16Unorm` / `Depth32Float` early-Z culling across arbitrarily reordered or newly inserted chunks with **zero CPU re-packing** of cached chunk buffers!
   - **Per-segment rank reset & non-integer transform safety**: When a `Backdrop` or isolated layer splits the scene into separate render passes (clearing `Memoryless` depth), `rank_base` resets to `0` per pass segment so 16-bit depth precision (`65,535` levels) is never wasted across passes. Additionally, any chunk whose active `CompositorSlot` applies non-identity scale (`FlipMode::Scale`) or `Transform3D` projective transform automatically bypasses the `QuadCore` integer-pixel core split (routing to standard AA `Quad` draws) to eliminate 1-pixel core/fringe seams.
2. **Two-Level Clip Evaluation**:
   - Intra-chunk clips are resolved once when caching the chunk.
   - Cross-chunk ancestor clips (scrollport viewport clip, rounded modal mask, parent `overflow: hidden`) live in the tiny per-frame `ancestor_clips` array referenced by `ChunkHeader.ancestor_clip`, intersected in vertex/fragment shaders without invalidating cached chunks when an ancestor scrollport resizes or clips differently.

### 2.4 Generational `GlyphHandle` & `ImageHandle` (Zero Per-Frame Hash Lookups)
To eliminate the measured `1.33–1.62 ms` `atlases.prepare` overhead on zero-upload frames:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasHandle {
    pub slot: u32,
    pub epoch: u32,
}
```

- `AtlasAllocator` in `octara-render::plan::atlas` maintains a flat dense `Vec<AtlasSlotEntry>` with a monotonic `epoch: u32` incremented only when a slot is evicted/reallocated or an atlas page compacts.
- When a `PaintChunk` is planned for the first time, it resolves its glyphs/images into `AtlasHandle`s stored directly inside `ChunkInstances`.
- On subsequent frames, `atlases.prepare` validates each handle via an **`O(1)` array bounds + `slot.epoch == handle.epoch` check** (branch-predicted, L1-resident, **0 hashing**). Only cache misses or evicted epochs fall back to `GlyphKey` lookup + swash rasterization.
- Expected cost on 0-upload rebuild frames: **`1.33–1.62 ms` → `< 0.05 ms`**.

---

## 3. Part II — Unlocking Apple Metal 3.2+ Hardware Ceiling (`octara-render-metal` + `octara-gpu`)

**Locked hardware & OS floor**: **macOS 15.4+ (Apple Silicon `MTLGPUFamily::Apple7+` / M1+)** and **iOS 18.4+ (A14+ / `Apple7+`)** — 100% Unified Memory Architecture (UMA) and 100% Apple TBDR Metal 3.2+. Zero Intel Mac, zero discrete-VRAM `StorageModeManaged`, zero non-TBDR hardware fallback paths (private depth retained strictly under `#[cfg(target_abi = "sim")]` for iOS Simulator).

### 3.1 What `0.0.12` Already Uses vs. What Spec 23 Unlocks

| Hardware Capability | `0.0.12` Status | Spec 23 Target |
| --- | --- | --- |
| `MTLStorageMode::Memoryless` + `Depth16Unorm` TBDR depth | **Implemented** (`target.rs:181`, `prepare.rs:144`) | Preserved & extended to transient blur/stencil attachments |
| Persistent triple-buffered `StorageModeShared` ring arena (`setVertexBufferOffset`) | Missing (`10–11` `newBufferWithBytes` per rebuild) | **Wave R1** — 0 per-frame `MTLBuffer` allocations |
| `CAMetalLayer.framebufferOnly = true` (AFBC lossless tile compression + zero-blit `Raster::Full`) | Disabled (`metal_backend.rs:88`) | **Wave R1** — direct-to-drawable fast path on `Raster::Full` |
| Precompiled `.metallib` + `MTLBinaryArchive` persistent PSO cache | Missing (runtime `newLibraryWithSource`) | **Wave R1** — zero cold-start shader compilation jank |
| `MTLResidencySet` (Metal 3.2+ explicit queue residency) | Missing (per-draw implicit tracking) | **Wave R1** — single residency set bound to `MTLCommandQueue` |
| Chunk-indexed GPU buffers + `MTLIndirectCommandBuffer` (ICB) for high-density grids | Missing (per-batch CPU draw loop) | **Wave R2** — unified chunk ring + ICB fast path |
| TBDR Tile Shaders / Imageblocks + Dual-Kawase GPU `backdrop-filter` (Liquid Glass) | Missing (`Draw::Backdrop` → fallback `Quad`) | **Wave R3** — zero-bandwidth small blur + `SpatialTable`-aware Liquid Glass |
| Wide-gamut Display P3 + EDR (`wantsExtendedDynamicRangeContent`) | sRGB only (`BGRA8Unorm_sRGB`) | **Wave R3** — opt-in P3 / EDR `RGBA16Float` surface mode |

### 3.2 Four-Slice Persistent `FrameRing` Arena & Hardware Memory Alignment Rules
- `octara-render-metal` owns a **4-slice persistent `MTLStorageMode::Shared` ring buffer**. Slot selection wraps with a bitmask. The Metal worker limits submissions to **2 in flight** with an `MTLSharedEvent`, and a slice stays reserved until all commands that read it complete.
- Initial capacity: `4 MiB` per slice — strictly allocated as exact multiples of Apple Silicon's **16 KiB OS page size** (minimizing TLB misses), with **256-byte** sub-allocation alignment for `setVertexBufferOffset_atIndex` / `setFragmentBufferOffset_atIndex` (and matching Vulkan `minUniformBufferOffsetAlignment`).
- **Control-Plane Pad-Up vs. Data-Plane Power-of-2 Pack-Down**:
  - Low-count control/header tables (`ChunkHeader` `32 B`, `CompositorSlot` `128 B`, per-worker atomics wrapped in `#[repr(C, align(128))]` `CachePadded<T>` for Apple Silicon's 128-byte L1/L2 cache line) pad up to exact cache-line divisors for zero split-line fetches, bit-shift indexing (`idx << k`), and zero false sharing.
  - High-volume streaming GPU payload structs avoid non-power-of-2 straddling: `DrawInst` (`64 B`), `QuadInst` (`64 B`), `GlyphInst` (`24 B → 32 B`, carrying `byte_end: u32` for GPU `TextRevealTrack` with exact 4-glyph-per-128B-cache-line alignment and `id << 5` addressing), `ShadowInst` (`64 B → 32 B`), `ImageInst` (`96 B → 64 B`), and `GradientInst` (`80 B → 64 B`) via `half4` (`f16`) / `unorm8x4` color & corner-radius packing, while obsolete `80 B` `LayerProjection` is deleted into `128 B` `CompositorSlot`. Texture upload staging rows align to `64 B` (minimum `16 B`) for wide-burst GPU DMA. See [Spec 28](28-hardware-native-kernel-and-algorithmic-ceilings.md) for the full engine-wide binary-alignment audit and long-term `octara-kernel` / GPU-Driven Indirect roadmap.
- **Apple TBDR Shader Micro-Architecture Rules**:
  - Bind read-only per-pass/per-chunk tables (`ChunkHeader`, `CompositorSlot`, `Globals`) in Metal **`constant` address space** to hit the SIMD-group broadcast unit;
  - Use **`half` (FP16) `[[stage_in]]` varyings** for colors, UVs, and coverage to halve register pressure and double SIMD-group occupancy on fill-rate-bound 5K Retina displays;
  - Keep opaque core shaders (`QuadCore`, `ImageCore`) strictly **`discard_fragment()`-free** so Apple Silicon hardware Hidden Surface Removal (HSR) stays active.
- Cached incremental chunks occupy immutable spans in persistent `MTLHeap` pages with `StorageModeShared` on Apple silicon. A rebuilt frame reuses unchanged payloads and headers directly and passes its painter ranks separately. The allocator recycles retired spans after earlier GPU readers finish. iOS Simulator uses directly allocated shared buffers for the same page allocator because its heaps require private storage.

### 3.3 Direct-to-Drawable `framebufferOnly = true` & Lossless AFBC Compression
On Apple Silicon TBDR, `CAMetalLayer.framebufferOnly = true` enables hardware lossless framebuffer compression (AFBC) across the GPU tile write-out and WindowServer display scanout:
1. Default `CAMetalLayer` configuration sets **`framebufferOnly = true`** and **`maximumDrawableCount = 3`** paired with an engine-side **`2-in-flight` `MTLSharedEvent` pacing gate**. Keeping three drawables in the swapchain pool prevents ProMotion 120 Hz frame drops during occasional compositor jitter while the 2-in-flight gate caps input-to-photon latency (to be validated with M4 hardware A/B telemetry).
2. **`Raster::Full` fast path** (all active scrolling, full-screen animations, live resize, when `!resolve_output`):
   - Render directly into `drawable.texture()` — **0 `resolved` texture allocation, 0 full-screen `copyFromTexture` blit, full AFBC compression active**.
3. **`Raster::Damage(rect)` & `Raster::Reuse` fast path** (static screens with blinking caret, hover highlight, or small badge update):
   - Render the scissored `DamageRect` into the retained `MTLStorageMode::Private` backing texture, then present to `drawable.texture()` via a single fullscreen `Resolve` render pass (writing to a `framebufferOnly = true` drawable is a standard render target write, never a blit!).
4. **Automated `capture` readback** (`octara-gpu/src/metal_backend/capture.rs`) already uses its own offscreen `Private` texture + blit to `Shared` readback buffer, so `framebufferOnly = true` has zero impact on screenshots or parity tests.

### 3.4 Zero-Jank Startup: Precompiled `.metallib` + `MTLBinaryArchive`
- **Build-time `.metallib` (optional when Xcode Metal toolchain is present) + Runtime `MTLBinaryArchive` cache**:
  - Core shaders (`shared.metal`, `quad.metal`, `glyph.metal`, `shadow.metal`, `image.metal`, `resolve.metal`, `backdrop.metal`) compile into an `MTLBinaryArchive` stored in the OS cache directory keyed by `(octara_version, shader_sha256, device.name, os_build)`.
  - All 13+ core `MTLRenderPipelineState` variants are pre-warmed from the binary archive on the Metal worker thread during device initialization, eliminating first-frame pipeline compilation stalls completely.
  - iOS Simulator keeps its prewarmed pipeline states in memory because the simulated device cannot serialize a native GPU archive.

### 3.5 Metal 3.2+ `MTLResidencySet`
- Because macOS 15.4+ and iOS 18.4+ unconditionally ship Metal 3.2+, `octara-render-metal` attaches one `MTLResidencySet` to the `MTLCommandQueue` holding:
  - All active glyph & image atlas textures;
  - The persistent `FrameRing` and retained chunk buffers;
  - Persistent backing/blur pyramid textures.
- `commit()` is called only when an atlas page grows or a surface resizes, removing per-command-buffer resource tracking overhead from the render hot path.

### 3.6 Apple Silicon TBDR Real-Time `backdrop-filter` / Liquid Glass
`Draw::Backdrop` is upgraded from its `0.0.12` fallback quad to a first-class GPU pipeline designed specifically to preserve **`SpatialTable` zero-rebuild scrolling** and **`DamageRect` partial rasterization**:

1. **Tier A — On-Chip TBDR Tile Shader / Programmable Blending (0-radius per-pixel backdrop effects)**:
   - On Apple Silicon TBDR, on-chip tiles are `32×32` (or `16×16`) pixels and Tile Kernels cannot read across neighboring tile boundaries (so spatial blur `r > 0` inside an Imageblock would create visible 32 px tile seams).
   - Therefore, Tier A is used strictly for **0-radius per-pixel operations** on `[[color(0)]]` — vibrancy lift, saturation/contrast grading, blend modes (`multiply`/`overlay`/`color-dodge`), procedural grain/dithering, and analytic rim highlights — achieving **zero DRAM read/write round-trip** with zero tile artifacts.
2. **Tier B — Downsampled Dual-Kawase Pyramid (all spatial blur `r > 0`, e.g., Liquid Glass `r = 4..48 px`)**:
   - All spatial backdrop blurs (`r > 0`) read across tile boundaries via a tight, scissored Dual-Kawase pyramid: the planner splits the scene at the backdrop boundary into `Underlay` and `Overlay` segments, downsamples **only `backdrop.bounds.inflate(r)`** (`½× → ¼× → ⅛×`) and upsamples via Dual-Kawase tent passes into a small transient `RGBA16Float` texture (`< 0.12 ms` GPU for a typical header on Apple Silicon), then composites with chromatic/specular glass shading in the `Overlay` pass.
3. **Seamless `SpatialTable` + `DamageRect` Integration**:
   - **Zero-rebuild scrolling under fixed glass**: Because the backdrop's screen-space region and the scrolled underlay's `SpatialTable` offset are both GPU-evaluated, scrolling content *underneath* a fixed Liquid Glass header/sidebar updates the frosted glass at **locked 120 Hz with 0 CPU rebuild**.
   - **Radius-$r$ `DamageRect` inflation**: When `Raster::Damage(d)` intersects `backdrop.bounds.inflate(r)`, the damage planner inflates `d` to cover the affected glass neighborhood (`d ∪ (backdrop.bounds ∩ d.inflate(r))`) so partial updates never leave stale blur seams, while edits completely outside `backdrop.bounds.inflate(r)` skip the blur passes entirely.

---

## 4. Part III — Direct Native Vulkan 1.3 (`octara-render-vulkan`) & Minimal-Feature `wgpu`

### 4.1 Immediate Action (Landed Alongside Spec 23): Target-Minimal `wgpu` Features
Before `octara-render-vulkan` replaces `wgpu` on Linux, root `Cargo.toml` and `render/octara-render/Cargo.toml` strip all unused `wgpu` features (`default-features = false, features = ["std", "wgsl"]`):

| Target | Enabled `wgpu` Features | Eliminated Bloat |
| --- | --- | --- |
| **macOS / iOS (default)** | **None** (`octara-render-metal`) | Zero `wgpu`, zero `naga` |
| **macOS / iOS (`--features wgpu`)** | `["metal", "wgsl"]` | Drops `ash`, `glow`, `dx12`, `glsl-out`, `hlsl-out`, `spv-out`, `webgpu` |
| **Linux / Android (transitional)** | `["vulkan", "wgsl"]` | Drops `glow`, `khronos-egl`, `wayland-sys/egl`, `d3d12`, `glsl-out`, `hlsl-out`, `metal`, `webgpu` |
| **Windows (transitional)** | `["dx12", "wgsl"]` | Drops `ash`, `glow`, `vulkan`, `glsl-out`, `spv-out`, `metal`, `webgpu` |
| **Web (`--features webgpu`)** | `["webgpu", "wgsl"]` | Drops `wgpu-core`, `wgpu-hal`, `naga`, `parking_lot` (thin browser WebGPU binding only) |

### 4.2 Direct Linux & Android Vulkan 1.3 Backend (`render/octara-render-vulkan`)
Mirroring `octara-render-metal` (~2,000 LOC), `octara-render-vulkan` is a thin, direct Vulkan 1.3 encoder built directly on `ash` (raw Vulkan C ABI bindings, zero `wgpu-core` / zero `wgpu-hal` / zero runtime `naga`):

- **Hard Vulkan 1.3 Core Floor** (2022+ Mesa RADV/ANV/NVK, NVIDIA 515+, modern Android GPUs; zero Vulkan 1.0/1.1 legacy compatibility branches — legacy hardware may opt into `--features wgpu` explicitly):
  - **`VK_KHR_dynamic_rendering`** (core in 1.3): Zero `VkRenderPass` / `VkFramebuffer` combinatorial boilerplate.
  - **`VK_KHR_synchronization2`** (core in 1.3): Clean, fine-grained pipeline barriers (`vkCmdPipelineBarrier2`).
  - **Timeline semaphore** (core in 1.2+): A single monotonic timeline coordinates four upload slices and limits graphics work to two submissions in flight.
  - **Persistent Mapped Ring Arena**: The ring prefers coherent device-local host-visible memory where available. The default pipelines pass globals and the `ChunkHeader` buffer device address in push constants. Warm frames reuse their upload buffer and per-slice descriptor storage.
  - **Precompiled SPIR-V Shaders + `VkPipelineCache`**: Shaders compiled to SPIR-V ahead of time (zero runtime `naga` in default Linux/Android builds; opt-in `custom-wgsl` feature mirrors `octara-render-metal`'s `naga` `wgsl-in` + `spv-out` path only for author custom materials). `VkPipelineCache` persisted to OS cache directory.
  - **Hardware Presentation & Zero-Copy Import**:
    - **`VK_GOOGLE_display_timing`**: The backend can query hardware presentation timestamps when the driver exposes the extension. `VK_EXT_present_timing` is a separate capability that requires newer bindings.
    - **`VK_KHR_present_wait` / `VK_KHR_present_id`**: Bounded 2-frame swapchain latency without CPU spin-waits.
    - **`VK_EXT_external_memory_dma_buf`** (Linux) & **`VK_ANDROID_external_memory_android_hardware_buffer`** (Android): Zero-copy `ImageSource::External` compositing for video decoders (`VA-API` / `MediaCodec`), cameras, and `WebKitGTK` / Android `Surface`.
    - **Sub-allocation**: Lightweight dedicated block allocator (or `gpu-allocator` Vulkan-only) for atlas pages, transient blur targets, and retained backing textures.

### 4.3 Layering & Dependency DAG Update
`tools/check_layers.py` enforces identical Layer-3 isolation for all native render backends:

```text
octara-render (default: plan)   <-- pure CPU: ChunkPlanCache, AtlasAllocator, SpatialTable, Damage, Schedule
        ▲               ▲               ▲
        │               │               │
octara-render-metal   octara-render-vulkan   (0.2.0: octara-render-dx12)
   (macOS / iOS)        (Linux / Android)            (Windows)
        ▲               ▲               ▲
        └───────────────┼───────────────┘
                        │
                    octara-gpu  (GpuBackend / GpuDevice / SurfaceSession)
                        ▲
                octara-host-native
```

- `octara-render::wgpu` remains strictly for `octara-host-web --features webgpu` and opt-in native parity testing (`--features wgpu`).
- Default macOS, iOS, and (post-Wave R4) Linux builds contain **zero `wgpu`** and **zero `naga`**.

### 4.4 Multi-Window Shared GPU Spine & Heterogeneous Multi-Monitor Pacing
Desktop applications routinely open multiple windows simultaneously (main window, floating `NSPanel`, settings window, pop-out DevTools) across displays with different refresh rates (e.g., 120 Hz built-in ProMotion + 60 Hz external monitor). All native backends enforce two strict invariants:

1. **Process-Wide Shared GPU Resources (1× per process)**:
   - One `GpuDevice` (`MTLDevice` / `VkDevice` / `ID3D12Device`), one primary command queue, one `Pipelines` + `MTLBinaryArchive`/`VkPipelineCache`, one shared glyph & image `Atlases`, one `MTLResidencySet` / global Bindless table, and one `Arc<FontRegistry>` + `ShapeCache` — opening 3 windows never multiplies atlas VRAM or shader caches.
2. **Window-Local Independent Presentation & Refresh Pacing**:
   - Each window owns its own `SurfaceSession`, per-window `FrameRing` swapchain synchronization, and per-monitor `DisplayLink` (macOS rebinds automatically on `NSScreen` change; Linux Wayland binds per-output `wl_output` frame callbacks). A 60 Hz secondary monitor never throttles a 120 Hz primary window.

---

## 5. Part IV — Closing the 60/120 Hz Live Resize Target

`0.0.11` Wave E4 (`d8b0d87`) proved progressive AppKit live resize without GPU queue drains, but measured **21.36 Hz** (`50 ms` max gap, `65.5 ms` final-size recovery) on a 60 Hz display. The remaining bottleneck is split across three seams that Spec 23 closes together:

1. **Visible-Viewport-First Incremental Layout**:
   - While `WindowRuntime::in_live_resize()` is active, `LayoutKernel` relayouts only the visible viewport + mounted `VirtualSlots` inside the viewport; parked/offscreen `ResidencyPool` slots and collapsed offscreen `Contain::LAYOUT` subtrees mark a deferred `needs_resize_relayout` bit reconciled lazily over the next frames after `end_live_resize` (or on scroll-in).
2. **Stable Quantized Drawable Storage + TopLeft Parent Clipping (Zero Mid-Drag Reallocation Drops)**:
   - Reallocating `CAMetalLayer.drawableSize` on every drag pixel causes macOS Core Animation to drop in-flight size-changing drawables (`presentedTime = 0`) unless serialized on 3-VSync scanout acknowledgement (`~20 Hz` ceiling).
   - Instead, during `in_live_resize()`, retain **stable oversized/quantized drawable storage** clipped cleanly by the parent view with `kCAGravityTopLeft`, while rendering exact live viewport coordinates directly to the `framebufferOnly = true` AFBC drawable via `FrameRing` (0 `MTLBuffer` allocs, 0 blits), shrinking/snapping drawable backing cleanly once live resize ends.
3. **DisplayLink-Paced Resize Cadence (Zero Scanout-Ack Stalls)**:
   - Coalesce multiple AppKit `setFrameSize:` notifications per display tick into one VSync-paced submission gated only by normal `2-in-flight` GPU pacing (never stalling on `addPresentedHandler` scanout acknowledgement).

**Acceptance Gate**:
- ≥ **58 Hz** sustained presentation cadence during continuous 2 s live resize on a 60 Hz display (and ≥ **110 Hz** on 120 Hz ProMotion);
- **< 16.7 ms** final-size recovery after mouse-up;
- Zero frame tearing or top-left jitter (`kCAGravityTopLeft` preserved).

---

## 6. Phased Implementation Roadmap & Hardware Gates

| Wave | Scope | Hard Acceptance Gate | Target Release |
| --- | --- | --- | --- |
| **R0** *(Done)* | Target-minimal `wgpu` features (`default-features = false`) + Spec 23 blueprint | `cargo tree` proves 0 `glow`/`khronos-egl`/`hlsl-out` on Linux, 0 `wgpu-core`/`naga` on Web, 0 `wgpu` on Apple default | `dev` (post-`0.0.12`) |
| **R1** | **Apple Metal Hardware Ceiling**: `FrameRing` triple-buffered arena (0 allocs/frame), `framebufferOnly = true` direct-to-drawable AFBC fast path, `MTLBinaryArchive` PSO cache, `MTLResidencySet` | M4 rebuild `DrawBuffers` alloc = `0`, cold start PSO hitch eliminated, `Raster::Full` blit = `0`, 106/106 GPU parity tests green | `0.0.14` (or `0.0.13b` fast-track) |
| **R2** | **Incremental `PaintChunk` + Generational `AtlasHandle` + Viewport Culling + 60/120 Hz Live Resize** | M4 rebuild prepare+encode `5.0–6.3 ms → ≤ 0.8 ms`, `atlases.prepare` `1.5 ms → ≤ 0.05 ms`, active instances `4,662 → ~1,100`, AppKit live resize `≥ 58 Hz` (60 Hz) / `≥ 110 Hz` (120 Hz) | `0.0.14` |
| **R3** | **GPU `backdrop-filter` / Liquid Glass & P3/EDR**: Metal TBDR Tile Shaders + Dual-Kawase pyramid integrated with `SpatialTable` + radius-$r$ `DamageRect` inflation; opt-in Display P3 / EDR | Locked 120 Hz (`≤ 8.33 ms` p95) scrolling complex markdown underneath a live Liquid Glass header (`0` CPU rebuilds, `0` stale blur seams on partial damage) | `0.0.14` |
| **R4** | **Direct Linux/Android Vulkan 1.3 (`octara-render-vulkan`)**: `ash` + Dynamic Rendering + Sync2 + Timeline Semaphores + Ring Arena + `VK_EXT_present_timing` + `dma_buf` + precompiled SPIR-V | Default Linux build has **0 `wgpu` and 0 `naga`**; pixel-parity with CPU reference renderer (`≤ 1 LSB` tolerance); 120 Hz sustained on Wayland/X11 | `0.0.14` / `0.1.0` |
| **R5** | **Windows Direct DX12 (`octara-render-dx12`)** | Default Windows build drops `wgpu`/`naga`; SwapChain waitable-object low-latency pacing | `0.2.0` |
