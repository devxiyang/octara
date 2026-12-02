# Octara GPU-Driven Architecture Refactor Execution Plan

> **NON-NEGOTIABLE DESIGN MANDATE (STATED THREE TIMES — ZERO EXCEPTIONS):**
> 1. **ZERO BACKWARD COMPATIBILITY. ZERO LEGACY CODE. ZERO SHIMS.**
> 2. **ZERO BACKWARD COMPATIBILITY. ZERO LEGACY CODE. ZERO SHIMS.**
> 3. **ZERO BACKWARD COMPATIBILITY. ZERO LEGACY CODE. ZERO SHIMS.**
>
> **NON-NEGOTIABLE TEST DISCIPLINE (ANTI-SHIM RULE):**
> **NEVER keep a legacy type, enum variant, struct field, compatibility adapter, `#[cfg(test)]` backdoor, fallback flag, or dual-track code path alive just to make an existing unit or integration test compile or pass.**
>
> Large portions of the existing test suite were written for the superseded CPU-driven pipeline (`CpuRenderer`, `FrameScene`, `PaintChunk`, `Item`, `octara-render::plan`, `hollow`, `optimization_oracle`, `airspace::Airspace` snapshot freezing, `FlatTree`, `scrollbars.rs`, `CADisplayLink`, `WgpuRenderer`, and Metal/Vulkan worker threads).
> When a phase deletes a legacy subsystem, **DELETE its legacy tests first**, and write clean replacement tests that assert directly on the new GPU-driven architecture (`GpuScene` ABI & page-pool invariants, real-GPU Metal 3.2 / Vulkan 1.3 `lavapipe` offscreen pixel verification, and behavioral contracts).

---

## 0. Scope, Companion Spec & Global Constraints

- **Companion architecture spec**: [`docs/GPU_DRIVEN_ARCHITECTURE.md`](./GPU_DRIVEN_ARCHITECTURE.md) — defines the target hardware floor, `#[repr(C)]` `GpuScene` ABI, 4-stage autonomous GPU pipeline, double-buffered `WorldSpatial`, `NativeCutout` airspace, Uniform 64-Prim Page Pool + 4 MB segments, and public GPU extension contracts.
- **Hard hardware floor (zero fallback branches)**:
  - **Apple**: Apple Silicon only (`MTLGPUFamilyApple7+`: M1+ / A14+) + macOS 15.4+ / iOS 18.4+ (Metal 3.2+).
  - **Linux / Windows / Android**: Vulkan 1.3 + Bindless (`descriptorIndexing`, `runtimeDescriptorArray`, `partiallyBound`) + 64-bit BDA (`bufferDeviceAddress`) + Subgroup Arithmetic & Ballot + Native FP16 (`shaderFloat16`) + Dynamic Rendering + `drawIndirectCount` + Timeline Semaphores. Headless Linux CI executes on Mesa `lavapipe`.
  - **Web**: `octara-host-web` stays self-contained on DOM (+ opt-in WebGPU inside `octara-host-web/src/gpu.rs`), decoupled from native `octara-render`.
- **Repository rules (`AGENTS.md` + `tools/check_layers.py`)**:
  - 100% English across all files, comments, docs, diagnostics, and commit messages.
  - Every non-test `.rs` file in `render/` and `hosts/` MUST stay `<= 600` lines. Split modules proactively.
  - Zero `std::thread` in `octara-render`.
  - Register new diagnostics (including `DiagnosticCode::UnsupportedGpuHardware`) in `core/octara-model/src/diagnostics.rs`.
  - Clean `cargo fmt --all -- --check`, `python3 tools/check_layers.py`, `cargo clippy --workspace --all-targets -- -D warnings`, and tests at the end of every phase.

---

## 1. Master Test Disposition Matrix (Delete vs Rewrite vs Keep)

Use this matrix strictly. Do **not** invent shims to preserve any test marked **DELETE** or **DELETE & REWRITE**.

### 1.1 Tests to DELETE Permanently (Testing Superseded Internal Mechanisms)

| File / Module | Phase | Why It Must Be Deleted |
| :--- | :--- | :--- |
| `render/octara-render/src/plan/*/tests.rs` & `src/plan/schedule/**/tests.rs` | Phase 1 | Tests deleted CPU `PlannerScratch`, `CompositorTable`, `RetainedSpan`, `DrawScheduler`, and `Damage` diffing |
| `render/octara-render/src/gpu/tests.rs` & `src/gpu/tests/*` | Phase 1 | Tests deleted `WgpuRenderer` inside `octara-render` (moved/simplified to Web-only `octara-host-web`) |
| `render/octara-render/src/graph/tests.rs` & `tests/graph_allocations.rs` | Phase 1 | Tests deleted `FrameGraph` intermediate pass planner |
| `render/octara-render/tests/integration/cpu.rs` | Phase 1 | Tests deleted `CpuRenderer` software rasterizer |
| `render/octara-render/tests/support/hollow.rs` & `tests/support/optimizations.rs` | Phase 1 | Tests deleted hollow-pass & CPU optimization-oracle heuristics |
| `render/octara-render-metal/src/atlas/tests.rs` | Phase 1 | Tests deleted CPU-uploaded glyph/shadow atlas mechanics |
| `render/octara-render-metal/tests/{buckets,fifo,hollow,optimization_oracle,templates}.rs` | Phase 1 | Tests deleted CPU bucket sorting, legacy worker FIFO, hollow passes, optimization oracle, and old template shaders |
| `render/octara-render-vulkan/tests/{hollow,optimization_oracle}.rs` | Phase 2 | Tests deleted hollow passes and CPU optimization-oracle heuristics |
| `render/octara-gpu/src/wgpu_executor/tests.rs` & `src/executor/tests.rs` | Phase 1 | Tests deleted background `wgpu` / Metal worker thread executor |
| `core/octara-model/src/paint/tests.rs` | Phase 2 | Tests deleted `PaintChunk` / `FrameScene` / `Item` enum display stream |
| `render/octara-pipeline/src/flat_tree/tests.rs` & `flat_tree/grid/tests.rs` | Phase 4 | Tests deleted `FlatTree` mirror (replaced by `octara-tree` Hot/Cold SoA tests) |

### 1.2 Tests to DELETE & REWRITE Against the GPU-Driven Architecture

| Existing File | Phase | Old Coupling | Clean Replacement Test |
| :--- | :--- | :--- | :--- |
| `render/octara-render/tests/integration/{main,fixtures,gpu,parity,paths}.rs` & `gpu/{micro_pipelines,transition}.rs` | Phase 1 | `CpuRenderer` + legacy `WgpuRenderer` | **New `octara-render` unit/integration suite**: `#[repr(C)]` ABI size/alignment/offset & `GPU_SCENE_ABI_VERSION` tests, Uniform 64-Prim Page Pool `alloc`/`free`/4 MB segment growth/Epoch reclamation tests, offline `CurveBuf` quadratic Bezier banding tests, and `UnsupportedGpuHardware` diagnostic tests |
| `render/octara-render-metal/tests/{parity,bindless}.rs` & `tests/support/{custom_pass,glass,live_patch,shader_backdrop}.rs` | Phase 1–3 | `CpuRenderer` oracle + old `SceneEncoder` | **Real Metal 3.2 GPU behavioral & golden visual suite**: offscreen Metal 3.2 readback verifying `SolidOpaque`, `RoundedQuad`, 100-texture single-draw Bindless, `Memoryless Depth16` Early-Z occlusion, Erf analytic shadows, GPU Compute Stage 1/1.5/2 + ICB execution, GPU self-rasterized Glyph Atlas + LRU eviction, Slug curves, `[[color(0)]]`/`imageblock` Tile Shaders, `NativeCutout`, and all 4 public GPU extension contracts |
| `render/octara-render-vulkan/tests/{parity,author_paint}.rs` | Phase 2–3 | `CpuRenderer` oracle + `octara-render::plan` | **Real Vulkan 1.3 (`lavapipe` & hardware) GPU behavioral & golden visual suite**: identical scene fixtures verified on Vulkan 1.3 Compute + BDA + Bindless + Subgroup compaction + `drawIndirectCount` + `Depth16` + GPU glyphs/curves |
| `render/octara-gpu/tests/{capture,frame_submission}.rs` | Phase 1 | Legacy worker-thread `FrameSubmission` | Direct `GpuContext` + `WindowGpuState` offscreen readback, multi-window shared residency, epoch fence retirement, and `IOSurface`/`DMABUF` handle import |
| `tooling/octara-inspect/tests/headless/airspace.rs` | Phase 1 | `airspace::Airspace` snapshot freezing + `CpuRenderer` | `NativeCutout` primitive emission, double-buffered `WorldSpatial` cutout hit-routing, and transactional sync flag verification on native view movement frames |
| `render/octara-pipeline/src/paint/tests.rs`, `tests/{borders,paint_incremental,native_engine}.rs` & `paint_incremental/updates.rs` | Phase 2 | `FrameScene` / `PaintChunk` / `Item` enum | Direct `GpuScene` page-pool mutation tests: dirty 64-prim page isolation (editing 1 item touches 1 page), `SpatialNode` / `MotionTrack` / `AnchorConstraint` / `ScrollbarDesc` / `ParagraphDesc` / `SelectionRange` emission, 0 alloc on warm frames |
| `examples/tests/{cjk.rs,support/design_gallery.rs,support/rich_text.rs}` & `examples/src/bin/screenshot.rs` | Phase 1 | `CpuRenderer::new().render(...)` | Pure layout/semantic assertions in headless tests; real-GPU Metal 3.2 / Vulkan 1.3 offscreen renderer in `screenshot.rs` and visual tests |
| `examples/desktop/tests/{design_gallery_metal,dst_performance,rich_text_gpu,scroll_gpu,native_webview}.rs` & `examples/desktop/src/bin/gpu_bench.rs` | Phase 1–2 | `CpuRenderer`, `WgpuRenderer`, `TextFramePlanner`, `octara_render::plan` | End-to-end GPU-driven benchmarks & real-GPU visual/scroll/resize/webview cutout tests (`O(1)` CPU encode, 100-texture single draw, GPU parallel resize wrap, `NativeCutout` live webview) |

### 1.3 Tests to KEEP Intact (Updating Only Broken Imports If Any)

- `core/octara-kernel/**`, `core/octara-runtime/**`, `core/octara-shader-compiler/**`, `core/octara-shader-macros/**`, `core/octara-macros/**`
- `ui/octara/**`, `ui/octara-headless/**`, `ui/octara-kit/**`, `ui/octara-markdown/**`, `ui/octara-icons/**`, `ui/octara-svg/**`, `ui/octara-fonts/**`
- `modules/**` (all 14 platform modules and mocks)
- `tooling/octara-inspect/tests/{audit,devtools,modules,repro_capture,windows,wire_vectors}.rs` and `headless/{gestures,native_views,printing,scrolling,telemetry,text_selection,tooltip}.rs` (keep 100% behavioral assertions; strip any `CpuRenderer` call)
- `render/octara-pipeline/tests/{host_measurement,hot_frame,layout_kernel,rollback,virtual_slots}.rs`, `src/layout/tests.rs`, `src/a11y/tests.rs`, `src/text/{tests.rs,balanced/tests.rs,line_block/tests.rs,segment_widths_tests.rs}` (keep all layout/text/a11y behavioral contracts; update `hot_frame` to assert 0 allocs on the new `GpuScene` direct-write path)
- `hosts/octara-host-web/**` (DOM transactions, rollback, input, modules, opt-in WebGPU)

---

## 2. Clean Start Protocol (Before Phase 1 Begins)

Before writing any Phase 1 code:
1. Create a fresh branch `feat/gpu-driven-engine` from clean `main` (containing `docs/GPU_DRIVEN_ARCHITECTURE.md` and `docs/GPU_DRIVEN_REFACTOR_PLAN.md`).
2. Delete any superseded experimental branches/worktrees only after confirming nothing needed remains there.
3. Add `DiagnosticCode::UnsupportedGpuHardware` to `core/octara-model/src/diagnostics.rs` right at the start of Phase 1.

---

## 3. Phase-by-Phase Mechanical Execution Plan

Each phase is a **vertical, self-contained cut** that leaves the entire workspace compiling, `tools/check_layers.py` passing, `cargo clippy --workspace --all-targets -- -D warnings` clean, zero legacy shims remaining for deleted layers, and real-GPU verification green.

---

### Phase 1 — Hard Hardware Floor, `octara-render` ABI & Page Pool, Bindless + `Memoryless Depth16` + Erf Shadows, Remove `CpuRenderer` & `Airspace` Snapshots

**Goal**: Lock the clean Apple7+ / macOS 15.4+ (Metal 3.2) & Vulkan 1.3 floor, abolish `CpuRenderer` and `octara-render::plan` / `wgpu` from `octara-render`, stand up the `#[repr(C)]` `GpuScene` ABI + Uniform 64-Prim Page Pool + 4 MB Segment allocator + 4 public GPU extension contracts, and deliver the single-pass Metal 3.2 TBDR renderer with Bindless textures, `MTLResidencySet`, `Memoryless Depth16` Early-Z/HSR, analytic Erf shadows, `NativeCutout`, shared `GpuContext` / per-window `WindowGpuState`, and Pull-Based `CAMetalDisplayLink`.

#### 1A. Delete First (Before Writing New Code)
- **Delete from `render/octara-render/`**:
  - `src/cpu.rs` (**abolish `CpuRenderer` completely**)
  - `src/plan.rs` and entire `src/plan/` directory
  - `src/graph/` directory
  - `src/gpu.rs` and entire `src/gpu/` directory (legacy `WgpuRenderer` moves minimal self-contained WebGPU bridge into `hosts/octara-host-web/src/gpu.rs` if `--features webgpu` is enabled)
  - `src/shape.rs`, `src/paths.rs`, `src/glyphs.rs`, `src/glyphs/`, `src/optimizations.rs`, `src/image_mips.rs`, `src/blocking.rs`, `src/compute.rs`
  - `tests/graph_allocations.rs`, `tests/integration/cpu.rs`, `tests/support/hollow.rs`, `tests/support/optimizations.rs`
- **Delete from `render/octara-render-metal/`**:
  - `src/prepare.rs`, `src/prepare/`
  - `src/encode.rs`, `src/encode/`
  - `src/pipeline/hollow.rs`, `src/recording.rs`, `src/backdrop.rs`, `src/shader_backdrop.rs`, `src/custom_pass.rs`, `src/transition.rs`
  - Legacy shaders: `src/shaders/{backdrop,crossfade,glyph,hollow,image,material,quad,resolve,shader_backdrop,shadow,shared}.metal`
  - Legacy tests: `src/atlas/tests.rs`, `tests/{buckets,fifo,hollow,optimization_oracle,templates}.rs`
- **Delete from `render/octara-gpu/`**:
  - `src/metal_backend/worker.rs`, `src/metal_backend/worker/`
  - `src/wgpu_backend.rs`, `src/wgpu_executor.rs`, `src/wgpu_executor/`
  - `src/executor.rs`, `src/executor/`
- **Delete from `render/octara-pipeline/`**:
  - `src/airspace.rs` (legacy snapshot-freeze state machine — replaced by `PrimKind::NativeCutout`)
- **Delete from `hosts/octara-host-native/`**:
  - All `CADisplayLink` / `CVDisplayLink` / `StorageModeManaged` / `respondsToSelector(newResidencySetWithDescriptor:)` branches and `wgpu` fallback paths on Apple targets.

#### 1B. Implement Clean Target Architecture
1. **`core/octara-model/src/diagnostics.rs`**:
   - Register `DiagnosticCode::UnsupportedGpuHardware` with clear English explanation listing required Apple7+/macOS 15.4+ or Vulkan 1.3 features.
2. **`render/octara-render/`** (all files `<= 600` lines, zero `wgpu` dependency, zero `std::thread`):
   - `src/abi.rs`: Exact 16-byte-aligned `#[repr(C)]` definitions (`SceneRootPush`, `SegmentTable`, `SceneRoot`, `WorldSpatial`, `GpuFrameFeedback`, `PrimPageDesc`, `ChunkBounds`, `SpatialNode`, `MotionTrack`, `AnchorConstraint`, `ScrollbarDesc`, `ParagraphDesc`, `WordSpan`, `CodeGridDesc`, `SelectionRange`, `PrimHeader`, `PrimKind` `0..=8`, typed payloads) + compile-time `GPU_SCENE_ABI_VERSION: u64`.
   - `build.rs`: Auto-generates byte-identical `gpu_scene_abi.metal.h` and `gpu_scene_abi.glsl` from Rust ABI definitions (zero drift).
   - `src/pages.rs`: Uniform 64-Prim Page Pool (`alloc_page`, `free_page`, `PageOrder`, 4 MB `SegmentTable` manager up to 16 segments, `EpochReclaimer` lock-free retirement).
   - `src/curves.rs`: Offline quadratic Bezier extraction and horizontal/vertical band builder populating `CurveBuf`.
   - `src/extensions.rs`: Public zero-copy extension contracts (`GpuBufferHandle`, `BindlessTextureHandle`, `GpuComputeExtension`, `GpuMaterialExtension`, `GpuMeshExtension`, `GpuProfilerHook`).
   - `src/capabilities.rs`: Hardware floor validation helpers emitting `DiagnosticCode::UnsupportedGpuHardware`.
   - `src/pixels.rs`: Keep pure RGBA/BGRA readback pixel buffer helpers for offscreen GPU tests.
3. **`hosts/octara-host-web/`**:
   - Decouple from `octara-render::gpu` / `wgpu` by keeping optional `--features webgpu` self-contained inside `hosts/octara-host-web/src/gpu.rs`. Update `tools/check_layers.py` if `octara-host-web` no longer needs `octara-render`.
4. **`render/octara-render-metal/`** (Pure Apple7+ / Metal 3.2, every file `<= 600` lines):
   - `src/context.rs`: Process-wide shared `GpuContext` (`MTLDevice` verified `supportsFamily(Apple7)`, single `MTLCommandQueue`, offline compiled `.metallib` `-O2`, `MTLBinaryArchive`, global `CurveBuf`, global `GlyphAtlas` 2D texture array, global `BindlessTextureTable` Argument Buffer + mandatory `MTLResidencySet`).
   - `src/window.rs`: Per-window `WindowGpuState` (independent `CAMetalLayer`, logical-px `GpuScene` paged buffers in `StorageModeShared` UMA with `HazardTrackingModeUntracked`, double-buffered `WorldSpatial[2]` & `GpuFrameFeedback[2]`, window-scoped `MTLResidencySet`, transient `MTLHeap`).
   - `src/shaders/`: Slim native MSL 3.2 shaders with `SceneRootPush` 8-byte root pointer, `half`/`half4` fragment ALU, tight vertex outputs (`SolidOpaque <= 24B`, `GlyphPrim <= 36B`, `RoundedQuad <= 48B`), `Memoryless Depth16Unorm` Early-Z/HSR, 10-instruction `half` analytic Erf shadows, Bindless texture sampling (`u32 tex_handle`), and `NativeCutout`.
   - `src/readback.rs`: Offscreen Metal 3.2 capture target for parity tests and `octara-inspect` pixel captures.
5. **`render/octara-gpu/`** & **`hosts/octara-host-native/`**:
   - Single-threaded synchronous-encode / async-GPU submission on Apple using `CAMetalDisplayLink` (`preferredFrameLatency = 1.0`, `<= 1` pending scanout frame, `0 Hz` pause on idle).
   - Dynamic `CAMetalLayer.opaque = !has_native_cutout`; interactive native views placed beneath `CAMetalLayer` with `hitTest:` querying `WorldSpatial[frame - 1]` and `CATransaction` + `presentsWithTransaction = true` only on frames where native view bounds/clip moved.
   - `IOSurface` / `CVMetalTextureCache` zero-copy import for `octara-video` / `octara-camera` into `BindlessTextureTable`.
6. **Downstream Call Sites (`octara-inspect`, `examples`, `examples/desktop`)**:
   - Strip `CpuRenderer` from `tooling/octara-inspect/src/driver.rs`; inject real-GPU offscreen capture backend for pixel captures; update `devtools/paint.rs` to inspect `GpuScene` pages/telemetry.
   - Update `examples/src/bin/screenshot.rs` and `examples/desktop/tests/*` to render via real Metal 3.2 offscreen capture.
   - Note: During Phase 1 only, `octara-pipeline` feeds the new `GpuScene` page pool via a clean direct writer module (deleted/replaced in Phase 2 when `FrameScene` itself is removed), while `octara-render-vulkan` is stubbed cleanly or updated directly in Phase 2 — **strictly no `CpuRenderer` or `plan.rs` kept alive**. (Recommended: update `octara-render-vulkan` cleanly right away in Phase 2 on the same branch or immediately following Phase 1 so `cargo test --workspace` stays 100% green at every commit!)

#### 1C. Phase 1 New Tests & Verification Gates
- **Write new tests**:
  - `render/octara-render/tests/abi_layout.rs`: Verify exact byte sizes, 16-byte alignments, field offsets, and `GPU_SCENE_ABI_VERSION` stability.
  - `render/octara-render/tests/page_pool.rs`: Verify 64-prim page `alloc`/`free`, 0 external fragmentation across 100k churn cycles, 4 MB multi-segment zero-copy growth, and `EpochReclaimer` lock-free retirement.
  - `render/octara-render-metal/tests/gpu_driven_phase1.rs`: Real Metal 3.2 offscreen tests for Bindless 100-texture single draw, `Memoryless Depth16` Front-to-Back occlusion, analytic Erf shadows, `NativeCutout` punch-through alpha=0 + overlay above cutout, multi-window shared `GpuContext` + DPI `scale_factor` change without scene rebuild.
  - `tooling/octara-inspect/tests/headless/airspace.rs`: Rewritten for `NativeCutout` + `WorldSpatial` hit routing + transactional sync flags.
- **Mandatory Zero-Legacy `git grep` Audit Gate (MUST return 0 matches)**:
  ```sh
  ! git grep -nE 'CpuRenderer|StorageModeManaged|CADisplayLink|CVDisplayLink|octara_render::plan|AirspaceFrame' -- core render hosts tooling examples apps
  ```
- **Gates**: `python3 tools/check_layers.py`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `OCTARA_REQUIRE_GPU=1 cargo test -p octara-render -p octara-render-metal -p octara-gpu --locked`, `cargo test --workspace --locked`, Wasm & iOS-sim checks.

---

### Phase 2 — Autonomous Compute Pipeline (Stage 1 / 1.5 / 2), GPU-Encoded ICB, Vulkan 1.3 Parity & Abolish `FrameScene` / `Item` Enum Stream

**Goal**: Eliminate the CPU-driven `FrameScene` / `PaintChunk` / `Item` enum translation pipeline and `scrollbars.rs` completely. `octara-pipeline` writes dirty 64-prim pages directly into `GpuScene`. Ship full GPU Compute Stage 1, 1.5, and 2 (including GPU-encoded `MTLIndirectCommandBuffer` on Metal 3.2) and ship the isomorphic Vulkan 1.3 GPU-driven engine (verified on Mesa `lavapipe` in CI).

#### 2A. Delete First
- **Delete from `core/octara-model/src/paint/`**:
  - `buckets.rs`, `chunk.rs`, `frame_scene.rs`, `item.rs`, `picture.rs`, `tests.rs` (retain only semantic authoring values: `color`, `image`, `path`, `icon`, `canvas`, `program`, `glyph` font identity).
- **Delete from `render/octara-pipeline/src/`**:
  - `paint/chunk.rs`, `paint/chunk/`, `paint/scene.rs`, `paint/compiler.rs`, `paint/compiler/`, `paint/scrollbars.rs`, `paint/storage.rs`, `paint/tracks.rs`
  - High-frequency per-scroll CPU anchor recalculation path in `layout/anchor.rs` (retain only initial constraint registration into `AnchorConstraint`).
- **Delete from `render/octara-render-vulkan/`**:
  - Entire legacy `src/encode/`, `src/shaders/`, `src/blur/`, `src/custom/`, `src/pipeline/`, `src/capture.rs`, `src/atlas.rs`, `src/ring.rs`
  - Legacy `render/octara-gpu/src/vulkan_backend/worker.rs`
  - Legacy tests `render/octara-render-vulkan/tests/{hollow,optimization_oracle}.rs`.

#### 2B. Implement Clean Target Architecture
1. **`render/octara-pipeline/`**:
   - New `src/gpu_emit/`: Writes dirty subtrees directly into `GpuScene` 64-prim pages (`PrimPageDesc`, `PrimHeader`, payloads), registers `SpatialNode` (with `depth`, `sticky_limits`, `clip`), `MotionTrack`, `AnchorConstraint`, `ScrollbarDesc`, `ParagraphDesc` + `WordSpan`, `CodeGridDesc`, and `SelectionRange`.
   - Warm scroll/hover/animation ticks touch **only `SceneRoot` scalars** and new `MotionTrack` descriptors — **zero page rebuild, 0 Rust heap allocations**.
   - `NativeEngine` reads double-buffered `WorldSpatial[(frame - 1) & 1]` for zero-stall CPU Hit-Test and AccessKit bounds.
2. **`render/octara-render-metal/` (Stage 1, Stage 1.5, Stage 2 Native MSL 3.2 Compute + ICB)**:
   - `stage1_motion_spatial.metal`: Parallel `MotionTrack` solver + `any_track_active` idle bit → `depth = 0..max_spatial_depth` propagation into `WorldSpatial[frame & 1]` → `AnchorKernel` auto-flip → `ScrollbarKernel` → coarse page culling & monotonic `z_base`.
   - `stage15_expand.metal`: On-demand GPU parallel resize word-wrap (`ParagraphDesc` + `WordSpan` → updated `GlyphPrim` positions & `out_height_px`), 4B-cell `CodeGridDesc` expansion, `SelectionRange` merged highlight/caret generation, 100k-row prefix-sum list positioning, and `GpuComputeExtension(PreCull)` dispatch.
   - `stage2_cull_icb.metal`: 1 64-thread workgroup per visible `PrimPage` (`2 x 32` SIMD-groups) → fine clip cull + automatic opaque-core splitting for large rounded cards + `glyph_table` LRU frame stamp + lock-free order-preserving prefix sum (`simd_ballot` + `simd_prefix_exclusive_sum`) producing Front-to-Back `VisibleOpaque[]` and Back-to-Front `VisibleAlpha[]` → `simd_shuffle_down` run-length detection writing `MTLIndirectCommandBuffer` directly on GPU + optional GPU Picking into `GpuFrameFeedback`.
   - The CPU executes two GPU-generated indirect command ranges in one render pass. It applies the writable depth state for opaque primitives and cutouts and the read-only depth state for translucent primitives. Apple7 inherits depth state from the render encoder.
3. **`render/octara-render-vulkan/` (Isomorphic Vulkan 1.3 Modern Profile Engine)**:
   - Hardware floor verification (`Vulkan 1.3.0+`, `dynamicRendering`, `synchronization2`, `timelineSemaphore`, `bufferDeviceAddress`, full Bindless `descriptorIndexing` with `maxPerStageDescriptorSampledImages >= 16_384`, Subgroup `BASIC | BALLOT | ARITHMETIC | SHUFFLE`, `shaderFloat16`, `drawIndirectCount`, `scalarBlockLayout`, `maxComputeWorkGroupInvocations >= 256`, `subgroupSize >= 16`) — failing fast with `DiagnosticCode::UnsupportedGpuHardware`.
   - Zero-fork automatic upgrades when exposed by the driver: Vulkan 1.4 / `VK_KHR_dynamic_rendering_local_read` (on-chip TBDR single-pass blending on Android/modern GPUs), `VK_EXT_device_generated_commands`, and `VK_EXT_mesh_shader`.
   - Native Slang/GLSL → SPIR-V 1.6 implementations of Stage 1, Stage 1.5, Stage 2 (`RunDesc[]` + `vkCmdDrawIndirectCount`), and Stage 4 (`Dynamic Rendering`, `Depth16`, Bindless, `half4`), consuming the exact generated `gpu_scene_abi.glsl` header.
   - Linux Wayland `wp_presentation` + `wl_subsurface_place_below` / `wl_subsurface_set_sync` + `DMABUF` import in `octara-host-native` / `octara-gpu`.

#### 2C. Phase 2 New Tests & Verification Gates
- **Rewrite tests**:
  - `render/octara-pipeline/tests/gpu_scene_emit.rs`: Dirty 64-prim page isolation (updating 1 row modifies only its pages), 0 allocs on warm scroll/hover/selection updates, GPU `AnchorConstraint` & `ScrollbarDesc` emission.
  - `render/octara-render-metal/tests/compute_icb.rs`: Order-preserving compaction exact painter's order on 20,000 overlapping opaque+alpha primitives, `O(1)` CPU encode time across 1k vs 20k prims, GPU parallel resize word-wrap accuracy vs reference wrapping across 200 paragraphs, GPU `any_track_active` idle sleep transition, and GPU Picking hit accuracy.
  - `render/octara-render-vulkan/tests/parity.rs`: Full visual & behavioral parity suite executed on Mesa `lavapipe` (CI) and native Vulkan 1.3 GPUs.
- **Mandatory Zero-Legacy `git grep` Audit Gate (MUST return 0 matches)**:
  ```sh
  ! git grep -nE 'FrameScene|PaintChunk|PaintScene|PaintNode|scrollbars\.rs|VkRenderPass' -- core render hosts tooling examples apps
  ```
- **Performance Gates (M4 Apple Silicon)**:
  - CPU render encode `< 0.1 ms`, constant `O(1)` from 1,000 to 20,000 primitives.
  - 200-paragraph live resize GPU word-wrap `< 0.1 ms`.
  - Smooth-scroll GPU P50 `< 0.5 ms`, `0` steady-state Rust heap allocations.

---

### Phase 3 — GPU Self-Rasterized Text & Slug Curves, Tile Shader Optical Effects & Public Extension Verification

**Goal**: Eliminate CPU `swash` / `zeno` rasterization from the render hot path completely, ship Stage 3 GPU self-rasterized `R8Unorm` Glyph Atlas (with LRU eviction) + Slug quadratic Bezier curves + GPU mipmaps/P3 transforms, ship Apple Silicon `[[color(0)]]` & `imageblock` Tile Shaders + `IOSurface`/`DMABUF` zero-copy video, and lock down all 4 public GPU extension contracts with end-to-end tests.

#### 3A. Delete First
- Remove `swash` and `zeno` from `render/octara-render-metal` and `render/octara-render-vulkan` (and strip all CPU glyph/path rasterization & staging upload paths).
- Remove offscreen intermediate passes for `mix-blend-mode`, tint overlays, and small-radius (`<= 12px`) backdrop blurs on Apple Silicon.

#### 3B. Implement Clean Target Architecture
1. **E-Core Outline Extraction (`octara-render/src/curves.rs` + E-core pool)**:
   - Parse `.ttf`/`.otf` `glyf`/`CFF` outlines once per font face into quadratic Bezier segments + horizontal/vertical band tables uploaded to global shared read-only `CurveBuf`.
2. **Stage 3 GPU Self-Rasterized Glyph Atlas + LRU**:
   - Compact miss collector gathers uncached small-size (`<= ATLAS_MAX_PX`) glyphs for the frame.
   - Lightweight Tile Render Pass rasterizes all missed glyphs in parallel from `CurveBuf` directly into global `StorageModePrivate` `R8Unorm` 2D Texture Array (`2048x2048 x 1..4` slices), preserving Apple Silicon hardware lossless compression with zero CPU staging copies.
   - When occupancy exceeds 90%, recycle slots with oldest `last_used_frame` safely past `completed_epoch`.
3. **Stage 4 Slug Quadratic Bezier Analytical Curves (`PrimKind::AnalyticCurve`)**:
   - Renders large text (`> ATLAS_MAX_PX`), zoomed/rotated text, SVG icons, and arbitrary vector paths directly from `CurveBuf` in fragment shaders with exact analytical antialiasing and zero atlas thrash.
4. **Stage 3 GPU Media Prep & Zero-Copy Video**:
   - Hardware mipmaps (`generateMipmaps` / GPU Lanczos-3), premultiply alpha, Display-P3 & XDR EDR color matrix transforms on GPU.
   - `IOSurface` / `DMABUF` bi-planar `Y/CbCr` Bindless sampling + automatic hardware Display Overlay bypass when fullscreen and unoccluded.
5. **Stage 4 Apple Silicon Tile SRAM Effects**:
   - `[[color(0)]]` Programmable Blending for `mix-blend-mode` and tint backdrops (0 offscreen textures).
   - `imageblock<T>` Tile Shader for small-radius (`<= 12px`) backdrop blur; single `MTLHeap` (`makeAliasable()`) + half/quarter-res `half4` Dual Kawase for large-radius blur.
6. **Public GPU Extension Contracts End-to-End**:
   - Wire `GPU_SCENE_ABI_VERSION` validation + `GpuComputeExtension`, `GpuMaterialExtension`, `GpuMeshExtension`, and `GpuProfilerHook` (`MTLCounterSampleBuffer` / `vkCmdWriteTimestamp` + `SlabStats`/`ResidencyStats`) cleanly in both Metal 3.2 and Vulkan 1.3.
7. **Shared small-texture allocation and reclaimable caches**:
   - Suballocate small icons and avatars up to `128×128` in a shared Metal heap or `2048×2048` texture array. Use shared Vulkan allocations to reduce pressure on `maxMemoryAllocationCount`.
   - Allocate each window's Dual Kawase transient heap on its first large-radius blur.
   - Transition rebuildable Metal glyph atlases, transient heaps, and thumbnail caches to `MTLPurgeableState::Volatile` when inactive or under memory pressure, after their GPU readers retire. Restore purged resources on the GPU in under `0.3 ms`.

#### 3C. Phase 3 New Tests & Verification Gates
- **Write new tests**:
  - `render/octara-render-metal/tests/gpu_text_vectors.rs`: Cold 10,000-char CJK glyph generation `< 0.5 ms` with 0 CPU rasterization; zoom/scale animation 0 atlas uploads; Glyph Atlas LRU eviction stress test across 8 fonts staying within 16 MB cap; SVG & arbitrary path parity via Slug Bezier shader.
  - `render/octara-render-metal/tests/tile_and_extensions.rs`: `[[color(0)]]` blend modes, `imageblock` small-radius blur, `MTLHeap` Dual Kawase blur, and open-source example tests exercising `GpuComputeExtension`, `GpuMaterialExtension`, `GpuMeshExtension`, and `GpuProfilerHook` (including ABI version mismatch rejection).
  - Matching Vulkan 1.3 tests verified on `lavapipe` and native GPUs.
- **Mandatory Zero-Legacy `git grep` Audit Gate**:
  ```sh
  ! git grep -nE '\bswash\b|\bzeno\b' -- render/octara-render-metal render/octara-render-vulkan render/octara-render
  ```

---

### Phase 4 — Deep Kernel-to-GPU Control-Plane Refactor (Eliminate Mirror Trees, `Mutex` Bridges, Dead `octara-kernel` Modules & `octara-gpu` Hop + VRAM Polish)

**Goal**: Completely streamline the Layer 1 kernel-to-GPU spine while preserving `octara-runtime`'s public reactive authoring API (`El`, `Styled`, `App`, `octara-kit`, `octara-markdown`, deterministic replay). Streaming Markdown, live resize, hover, and 10,000-row lists sustain CPU P99 `< 1 ms` (hover/spatial hot patches `< 5 us`). Require zero allocations on warmed scroll and retained color or spatial patches, and `< 1.5 MB` small-window VRAM.

#### 4A. Delete First
- **Delete from `render/octara-pipeline/src/`**:
  - Entire `flat_tree.rs` and `flat_tree/` directory (including `flat_tree/tests.rs` and `flat_tree/grid/tests.rs`).
  - Mirrored `TaffyTree` sync layer (`layout/kernel/sync.rs` and mirrored `TaffyTree` state).
  - `NativePublication`'s `Arc<Mutex<NativePublicationState>>`, `StagedFrame`, and `Arc<NativeFrame>` wrapper.
- **Delete dead CPU-rendering modules from `core/octara-kernel/src/`**:
  - `band_atlas.rs`, `scanline.rs`, `vm_arena.rs`, `tile_mask.rs`, `ring.rs`, and `block_tree.rs` (plus their obsolete unit tests).
- **Collapse and delete redundant `render/octara-gpu/` crate**:
  - Move the ~250 LOC of `CAMetalLayer`/drawable and `VkSwapchainKHR` surface lifecycle directly into `octara-render-metal` and `octara-render-vulkan`; remove `render/octara-gpu` from workspace `Cargo.toml` and `tools/check_layers.py` so `octara-host-native` calls the native GPU backend directly with zero middleman hop.

#### 4B. Implement Clean Target Architecture
1. **`core/octara-tree/` In-Place Hot/Cold SoA + Single Dense `NodeId::index()`**:
   - Extend `NodeArena`'s dense index columns with cache-line-packed topology (`parent`, `first_child`, sibling ordinals), layout rects, and clip/scroll flags. Derive `spatial_id` from the retained node slot. The generation-indexed scene directory keeps page handles until the consuming draw fence completes, including when the authored node slot has been reused. Keep cold fields (a11y labels, tooltips, rare style details) in sparse side tables.
   - Replace every hot-path `HashMap` / `EntityMap` lookup across `octara-tree` and `octara-pipeline` with dense `u32` / `NodeId::index()` direct indexing.
2. **Direct Taffy on `NodeArena` + Strict Layout Containment + Multi-Core P-Core Layout**:
   - Implement Taffy 0.16.1 `LayoutPartialTree` / `TraversePartialTree` directly over `octara-tree`'s dense arrays (zero mirror `TaffyTree`, zero sync copy).
   - Enforce hard containment boundaries on scroll containers, fixed-size cards, and virtualized list rows so streaming token appends or single-row edits stop dirty propagation at the nearest boundary; dispatch independent dirty subtrees in parallel across P-cores (`layout/parallel.rs`).
3. **Zero-Cycle Physical Fast-Lane + Bitwise Dirty Short-Circuiting + Single-Pass `DirtyBitmap` Emission**:
   - Pure animation/momentum/caret ticks and non-crossing pointer moves bypass `octara-runtime` Cycle → `Tree` → `Layout` → `Pipeline`, updating only `SceneRoot` scalars.
   - `TreeDelta` carries a 4-bit dirty mask (`STRUCTURE | LAYOUT | SPATIAL_ONLY | PAINT_ONLY`): `SPATIAL_ONLY` patches `SpatialNode`/`MotionTrack` in place (16B UMA); `PAINT_ONLY` (e.g., hover color/border) patches the 4B `color: u32` in its `PrimPage` in place (`< 5 us`), skipping Taffy and page reallocation.
   - Primitive emission scans strictly set bits in `DirtyBitmap` (never traversing clean subtrees).
4. **Explicit P-Core / E-Core QoS Offloading & End-to-End Frame Arena Zero-Alloc**:
   - Dedicated E-core worker pool (`QOS_CLASS_UTILITY` on Apple, low-priority worker pool on Linux) owns font outline extraction, offscreen initial Parley shaping, image container decoding, and AccessKit tree projection.
   - Reuse persistent scratch across `octara-runtime` (`TxBuilder`, `TreeDelta`) and `octara-pipeline`. Retained scroll and paint/spatial patches require **0 `malloc` / 0 `free`** after warmup. Allow Taffy relayout and Parley shaping of new input to allocate within the latency budget.
5. **GPU VRAM & Cache-Line Footprint Polish (P0/P1)**:
   - Switch `GpuScene` page segments to exact **`1:2` hardware-page-aligned tiered sizing** (single combined buffer sub-sliced at 16 KB boundaries: **Segment 0 = `48 KB` (`16 KB` headers + `32 KB` payloads, 1,024 prims)**, Segment 1 = `192 KB`, Segment 2 = `768 KB`, Segments 3..15 = `3 MB` each — eliminating 50% dead header space) and write directly into UMA `StorageModeShared` buffers on Apple Silicon (deleting duplicate CPU `PageSegment` shadow copies).
   - Enforce power-of-two hot ABI strides (`16B` / `32B` / `64B` — zero 48B cache-line straddling), split `SpatialNode` into 64B hot + sparse `SpatialExtra` cold tables, and pack visual parameters (`radius`, `border`, `sigma`, `spread`, `opacity`) as `f16` inside the 32B `PrimPayload` while keeping all positions/dimensions `f32`.
   - Verify small-texture `MTLHeap`/2D-Array suballocation, `MTLPurgeableState::Volatile` recovery, and optional ASTC/BC7 support.
6. **Minimal layout dependencies and calculated lengths**:
   - Use Taffy 0.16.1 with default features disabled and `std`, `flexbox`, `grid`, `content_size`, and `calc` enabled. Use clap 4.6.10, aho-corasick 1.1.5, and sha2 0.11.3. Keep ICU Segmenter pinned to `~2.3.0`.
   - Use Skrifa 0.49.0 for shared GPU outlines and Markdown math. Keep browser WebGPU directly on web-sys.
   - Resolve authored calculated lengths through the native Taffy term arena and emit the same expressions as CSS in the Web host.

#### 4C. Phase 4 New Tests & Verification Gates
- **Write new tests**:
  - `core/octara-tree/tests/hot_cold_soa.rs`: Dense topology traversal, spatial containment queries, generation reuse, and zero hot-path allocations.
  - `render/octara-pipeline/tests/containment_and_zero_alloc.rs`: Streaming token appends dirty only the active block. Measure streaming updates, live resize, and warm scroll at CPU P99 `< 1 ms`. Require zero allocations for warmed scroll and report relayout and shaping allocations. Verify the `SPATIAL_ONLY` and `PAINT_ONLY` short-circuits, the `< 5 us` hover patch, and physical ticks that bypass the runtime Cycle.
  - `render/octara-render/tests/vram_budget.rs`: Static assertions verifying power-of-two hot ABI strides (`16B`/`32B`/`64B`), zero internal padding holes, `< 1.5 MB` resident memory for an idle/small window (`48 KB` Segment 0), small-texture `MTLHeap` suballocation, and `MTLPurgeableState::Volatile` recovery.
- **Mandatory Zero-Legacy `git grep` Audit Gate**:
  ```sh
  ! git grep -nE '\b(FlatTree|BandAtlas|Scanline|TileMask64|ShadowRing128|BlockFlatTree|VmArena|TaffyTree)\b|octara_gpu' -- core render hosts tooling examples apps
  ```

---

### Phase 5 — Metal 4 Primary Submission Shell (with Metal 3.2 Baseline Compatibility)

**Goal**: Unlock Metal 4 (`MTL4CommandQueue`, `MTL4CommandAllocator`, `MTL4ArgumentTable`, unified `MTL4ComputeCommandEncoder`, `MTL4RenderCommandEncoder`) automatically on macOS 26+ / iOS 26+ while keeping macOS 15.4+ / iOS 18.4+ working via the Metal 3.2 baseline shell — sharing **100% of `octara-render` ABI, `.metallib` shaders, `MTLResidencySet`, Bindless tables, and GPU-encoded ICBs** with zero engine fork.

#### 5A. Scope Boundary (No Fork, Thin Shell Only)
- Confined strictly to `render/octara-render-metal/src/submit/` (each file `<= 600` lines; ~250 LOC per shell).
- Zero changes to `octara-render` ABI, `.metal` shaders, `octara-pipeline`, `octara-render-vulkan`, or `octara-host-web`.

#### 5B. Implement Clean Submission Shells
1. **`SubmitBackend` selection once at `GpuContext::new`**:
   - Detect Metal 4 queue creation once at startup (`SubmitBackend::Metal4` on macOS 26+ / iOS 26+, `SubmitBackend::Metal3` on macOS 15.4–25 / iOS 18.4–25), plus an explicit test constructor to exercise both shells on macOS 26+ hosts.
2. **`render/octara-render-metal/src/submit/metal4.rs`**:
   - `MTL4CommandQueue` + per-window double-buffered `MTL4CommandAllocator` (`reset()` once epoch fence completes — zero driver allocs, zero `retainedReferences` overhead, zero manual `pin_scene`).
   - `MTL4ArgumentTable` binding `SceneRootPush` and global resource tables once per encoder.
   - Unified `MTL4ComputeCommandEncoder` executing Stage 1, Stage 1.5, Stage 2, feedback clears, texture copies, and mipmaps in one encoder with explicit `barrier`s.
   - `MTL4RenderCommandEncoder` executing the identical Stage 2 GPU-encoded ICB with `MTLSharedEvent` synchronization.
3. **`render/octara-render-metal/src/submit/metal3.rs`**:
   - Clean Metal 3.2 baseline shell executing the exact same `.metallib`, `MTLResidencySet`, and ICB.

#### 5C. Phase 5 New Tests & Verification Gates
- **Write new tests**:
  - `render/octara-render-metal/tests/metal4_parity.rs`: Runs the full GPU-driven offscreen scene suite (Bindless 100-texture single draw, `Memoryless Depth16` Early-Z, Compute Stage 1/1.5/2 + ICB, GPU self-rasterized glyphs, Slug curves, Tile Shaders, `NativeCutout`) on **both** `SubmitBackend::Metal4` and `SubmitBackend::Metal3` on macOS 26+ hosts and asserts **bit-identical** RGBA readback (`max_channel_diff == 0`), plus zero allocator growth across 256 warm frames on `MTL4CommandAllocator`.

---

## 4. Final Workspace Acceptance Checklist (Every Phase Must Pass Before Merging)

Run and pass **all** of the following before completing any phase:

1. `python3 tools/check_layers.py` — zero dependency violations, every non-test file in `render/` & `hosts/` `<= 600` lines, zero `std::thread` in `octara-render`.
2. `python3 tools/check_profiles.py` — zero profile regressions.
3. `cargo fmt --all -- --check` — clean formatting.
4. `cargo clippy --workspace --all-targets -- -D warnings` — zero warnings.
5. `cargo test --workspace --locked` — all retained and rewritten tests pass with zero shims.
6. `OCTARA_REQUIRE_GPU=1 cargo test -p octara-render -p octara-render-metal --locked` on Apple Silicon and the required-GPU `octara-render-vulkan` suite on Linux lavapipe. Select 512-bit software vectors for the lavapipe Modern Profile gate.
7. Cross-target checks:
   - `cargo check --target wasm32-unknown-unknown -p octara-markdown --all-features`
   - `cargo check --target wasm32-unknown-unknown -p octara-host-web`
   - `cargo check --target wasm32-unknown-unknown -p octara-host-web --features webgpu`
   - `IPHONEOS_DEPLOYMENT_TARGET=18.4 cargo check --target aarch64-apple-ios-sim -p octara-host-native`
8. Phase-specific **Zero-Legacy `git grep` Audit Gate** returns 0 matches.
9. Clean up temporary benchmark artifacts and build directories when releasing; regenerate `skills/octara/` (`octara-cli skill export skills`) only when finalizing a release.
