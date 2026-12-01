# Spec 32 — Declarative Render Graph, Compiler Static Hoisting, Virtual-Memory Arenas & Silicon Ceilings (`0.1.2`–`0.1.4`)

> **Status**: Active Architecture Specification (`0.1.2` → `0.1.3` → `0.1.4`, preceding `0.2.0` Tier-2 expansion)
>
> **Companion Specs**: [Spec 23](23-incremental-chunk-renderer-and-native-gpu-backends.md) (Incremental `PaintChunk` & Direct GPU Backends), [Spec 28](28-hardware-native-kernel-and-algorithmic-ceilings.md) (Layer-0 `octara-kernel` & Algorithmic Ceilings), [Spec 30](30-clean-sheet-style-ui-headless-and-kit.md) (Clean-Sheet Style/UI/Kit), [Spec 31](31-extension-spi-and-v1-protocol-contracts.md) (Frozen Extension SPIs & `v1` Golden Vectors)
>
> **Premise**: Land foundational compiler, microarchitecture, modern GPU, and network-inspired pacing paradigms in `0.1.2`–`0.1.4` so `0.2.0` backends (Windows DX12 SM 6.6, Android Vulkan 1.3, and `octara-host-tui`) inherit them cleanly with zero rewrite. Every optimization must pass deterministic verification, `tools/check_layers.py`, and measured hardware ceilings.

---

## 1. `0.1.2` — Declarative Render Graph, Bindless Uber-Draw & Adaptive Frame Pacing

### 1.1 Declarative Render Graph (`render/octara-render/src/graph/`)
Replace hand-coded per-backend pass sequencing and manual barrier management with a lightweight SSA **Render Graph** (`FrameGraph`) shared across Metal, Vulkan, future DX12, and the device-free planner:
- **SSA Logical Resources & Pass DAG**: Each pass declares logical transient textures/buffers read and written (monotonic SSA versions).
- **Dead Pass Elimination (DCE)**: Unreferenced or fully occluded passes are culled before backend encoding.
- **Linear-Scan Transient Memory Aliasing**: Non-overlapping transient offscreen targets (e.g., stacked Liquid Glass blur surfaces, isolated group-opacity layers, shadow scratch buffers) alias onto shared physical pages inside `MTLHeap` / Vulkan memory pools, reducing peak transient VRAM by 40–60%.
- **Automatic Barrier Synthesis**: Exact read/write hazard edges synthesize Vulkan `synchronization2` barriers (and future DX12 Enhanced Barriers) and Metal pass/heap fences automatically from graph topology.
- **Zero-Alloc Compilation**: Graph compilation uses `FrameBump` scratch (`0` heap allocations on warm frames).

### 1.2 Full Bindless Texture Indexing & Uber-DrawCall Compaction
- Unify atlas pages, glyph bands, and uploaded images behind dense `u32` bindless texture indices (Metal Argument Buffers + `MTLResidencySet`; Vulkan Descriptor Indexing).
- Update `DrawKey(u64)` and GPU instance payloads so texture changes no longer force draw-call splits on native bindless backends, collapsing heterogeneous UI scenes into minimal uber-draw calls while preserving strict Painter's Order where alpha blending requires it.

### 1.3 BBR-Style Adaptive Frame Pacing, ECN Backpressure & VRR Ladder
Treat the 8.33 ms frame pipeline (`Input -> Reactive/Layout -> Compositor -> GPU -> Scanout`) as a low-latency network path:
- **Adaptive In-Flight Depth (Anti-Bufferbloat)**:
  - Light GPU load (`gpu_ms < 3.0 ms` steady): tighten to **`1-in-flight` (Just-in-Time Latch)** to minimize input-to-photon latency for dragging, typing, and stylus interaction.
  - Heavy GPU load (`gpu_ms > 6.0 ms` or missed deadline): smoothly widen to **`2-in-flight`** to protect 120 Hz throughput.
- **ECN-Style Backpressure**: Consecutive budget overruns emit a structured `FrameBackpressure` signal to Lane 0/3, temporarily throttling non-critical background work (offscreen list pre-mounting, cold image pre-decoding, backdrop downsample quality).
- **Dynamic VRR Cadence Ladder**: Step display refresh requests cleanly across `120 Hz` (active gesture/spring) -> `60 Hz` (standard motion) -> `10–24 Hz` (blinking caret / video cadence) -> `0 Hz` (idle) via `CAMetalDisplayLink` / native frame pacing.

### 1.4 Unified Monotonic `FencingEpoch`
- Attach a single monotonic `FencingEpoch(u64)` across UI <-> Compositor <-> Live Resize <-> Native Airspace (`WebView` / `Video`) handoffs so stale geometry acknowledgements, superseded resize frames, and expired hit-test responses are deterministically discarded at the boundary.

---

## 2. `0.1.3` — Compiler Static Hoisting, Virtual-Memory Arenas & Anti-HoL Scheduling

### 2.1 `#[ui]` Static Subtree Constant Hoisting (`core/octara-macros` + `ui/octara`)
- Upgrade `#[ui]` / view compilation with partial evaluation: lift static subtree topology, literal labels, and `&'static CompiledStyle` descriptors into `.rodata` (`&'static TemplateBlueprint`), leaving only a compact **Dynamic Patch Slot Table** for signals, conditionals, and keyed lists.
- Target: 3–5× faster initial mount on static-heavy views with zero temporary `View` allocation churn and zero ergonomic regression.

### 2.2 64-Bit Virtual-Memory `FrameBump` (`core/octara-kernel`)
- On 64-bit native Unix/Apple platforms, back `FrameBump` with `mmap(PROT_NONE)` virtual reservation (e.g., 64 MiB virtual address range occupying zero physical RAM) plus demand-committed 16 KiB/4 KiB pages (`mprotect`) and a trailing hardware Guard Page.
- Guarantees pointer stability (zero `realloc` copies), deterministic overrun trapping, and a zero-copy `MTLDevice::newBufferWithBytesNoCopy` fast path on Apple Silicon UMA; retains portable `alloc` backing on `wasm32`.

### 2.3 Homogeneous Primitive Buckets (Branchless Auto-Vectorization)
- Partition `PaintChunk` hot batches into homogeneous primitive arrays (`Quad`, `Glyph`, `Image`, `Shadow`) so inner layout/paint/encode loops run branch-free and emit NEON / AVX2 vector code without BTB thrashing.

### 2.4 QUIC-Style 4-Priority Preemptive Scheduler (`P0 > P1 > P2 > P3`)
- Split single-FIFO UI work into four strict priority lanes:
  - `P0`: User input, cancellation, and compositor scroll/gesture ticks;
  - `P1`: Visible-viewport reactive/layout/paint work;
  - `P2`: Offscreen virtual-list pre-mounting and prefetching;
  - `P3`: Cold asset decode, cache compaction, and `lazy_drop`.
- Insert `0.5 ms` cooperative preemption checkpoints in `P1`/`P2` so massive tree expansions never head-of-line block `P0` input or cancellation.

---

## 3. `0.1.4` — Next-Gen GPU Shaders: Pass Fusion, Mesh Culling & Analytic/MSDF Zoom Text

### 3.1 Compile-Time Shader Pass Fusion (`core/octara-shader-compiler`)
- Fuse chained `BackdropEffect` / `ShaderMaterial` pipelines (blur + tint + grain + specular border + gamut conversion) into single Tile/Fragment kernels at compile time, eliminating intermediate offscreen DRAM round-trips.

### 3.2 Mesh Shader Hollow-Geometry Culling (Metal 3+ / Vulkan)
- Generate rounded-rect borders, 9-slice frames, and drop-shadow rings directly in GPU Mesh Shaders, culling fully transparent interiors before rasterization (40–60% fragment bandwidth savings on hollow borders and shadows), with automatic fallback to standard instanced paths on hardware without Mesh Shaders.

### 3.3 Subgroup / SIMD-Group Compute Prefix-Sum
- Use MSL `simd_prefix_exclusive_sum` and Vulkan `subgroupExclusiveAdd` inside compute binning passes for register-level parallel reduction without threadgroup shared-memory bank conflicts.

### 3.4 Analytic / MSDF GPU Vector Text for High-Scale & 3D Transforms
- Retain `BandAtlas` for crisp 1×–3× pixel-snapped body typography; route high-scale (`> 3×`), continuous-zoom, and 3D-transformed text through GPU Analytic/MSDF glyph rendering for zero re-rasterization and zero atlas churn.

---

## 4. Verification & Admission Discipline
Every milestone (`0.1.2`, `0.1.3`, `0.1.4`) MUST satisfy:
1. `python3 tools/check_layers.py` and `python3 tools/check_profiles.py` pass (`<= 600` lines per Rust source file, zero external deps in `core/octara-kernel`, zero `wgpu`/`naga` on default Apple/Linux/Web).
2. Deterministic Differential Oracles for Render Graph DCE/aliasing/barrier synthesis, Static Hoisting equivalence, `mmap` `FrameBump`, and Pass Fusion (`0.00 px` / bit-identical parity against reference paths).
3. M4 Metal GPU parity suite + Linux Vulkan verification + `performance` release 0-alloc / `p99.9` CI gates remain green.
