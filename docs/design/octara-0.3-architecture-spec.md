# Octara 0.3.0 Architecture Specification

> **Status**: Finalized Blueprint (incorporates all 6 sign-off conditions from adversarial architecture review)
> **Scope**: Core Control Plane (`octara-core`, `octara-pipeline`), Direct POD Wire (`octara-render`), Native GPU & OS Adapters (`octara-render-metal`, `octara-render-vulkan`, `octara-host-native`, `octara-host-web`), and 3-Tier Headless (`octara-inspect`)

---

## 1. North Star & Architectural Axioms

**Product Goal**: A modern native UI framework delivering **120 Hz smoothness, razor-sharp vector/text rendering, cross-platform reach (Apple / Linux / Windows / Web), zero mysterious cross-frame bugs, and low long-term maintenance cost**.

### Four Non-Negotiable Axioms
1. **CPU and GPU Each Do What Their Hardware Excels At**:
   - **CPU** owns sparse reactive updates, branching control flow, layout/shaping, virtualization, scalar animation/scroll physics, hit-testing, accessibility, coarse culling, and cache indexing — serving as the **single geometric source of truth**.
   - **GPU** owns massively parallel per-pixel/per-vertex rasterization, Slug analytic curve integration, cold-glyph atlas rasterization, backdrop blur, zero-copy video/HDR presentation, and opt-in application `CustomPass` compute/graphics shaders.
2. **Minimal Core, High-Speed Wire, First-Class Native Edges**:
   - Keep the core tiny, pure, and platform-agnostic.
   - Eliminate multi-stage CPU↔GPU scene translation (`GpuScene`, `PagePool`, `SegmentTable`, `SceneUpload`, `SceneReadFence`, `EpochReclaimer`, byte-diff snapshots).
   - Invest freely in clean, idiomatic native code at platform edges (AppKit/UIKit/Metal, Wayland/Vulkan, Win32/Vulkan, DOM/WebGPU).
3. **Bounded, Pragmatic Memory (Not Micro-Optimized Into State-Machine Fragility)**:
   - Do not build intricate per-frame LRU/volatile gymnastics just to shave 20–40 MiB of RAM/VRAM.
   - Every cache and store remains **strictly bounded**, retires resources deterministically on last-reader completion, and reclaims rebuildable GPU copies on `MemoryPressure::Critical` or device loss.
4. **First-Class 3-Tier Headless Built Into the Wire**:
   - Because CPU produces all authoritative geometry and emits a pure POD frame stream, headless logic tests (zero GPU), deterministic CPU software rasterization, and persistent offscreen GPU sessions consume the **exact same upstream pipeline**.

---

## 2. Authoritative CPU vs GPU Responsibility Matrix

| # | Engine Operation | Hardware Physics | Owner | Notes |
|---|---|---|---|---|
| 1 | Reactive Signal Graph & `TreeDelta` | Sparse graph, irregular branches, 1–50 dirty nodes | **CPU** | Fine-grained `octara-core` runtime |
| 2 | Incremental Layout (Flex/Grid) | Recursive tree constraints | **CPU** | Dirty-subtree incremental cache |
| 3 | Text Shaping, BiDi, Line Wrap, Caret, IME | Complex Unicode/Parley state machines | **CPU** | Separate shaping, line-break, and visible-run caches |
| 4 | Virtualization (`virtual_each`) | `O(log N + visible)` ordered extent index | **CPU** | Never traverse full 100k logical list per frame |
| 5 | Scroll / Spring / Momentum, Scrollbars, Anchor Flip | 1–50 active tracks, scalar math | **CPU** | Single source of truth for Paint, Hit-Test, A11y, & Cutouts |
| 6 | Transform Stack, `ClipChain`, Coarse Frustum Culling | Hierarchical container walk | **CPU** | Rotated AABB used for coarse culling only, never final clip |
| 7 | Painter Order, `PassOp` Boundaries, `PlacementPlan` | Linear stack walk | **CPU** | Exact span splits for Blur / Group / CustomPass |
| 8 | Glyph Atlas Directory & Allocation Policy | Hash lookup + page bump + `Scheduled`/`Ready` | **CPU** | Shared policy across Metal, Vulkan, & Headless |
| 9 | Cold Glyph Outline → `R8Unorm` Atlas Raster | Parallel per-pixel quadratic coverage | **GPU** (Pre-Pass) | Runs **only** when `raster_jobs > 0` (0 passes on warm frames) |
| 10 | Vector Icons, SVG, Math, >Threshold / Scaled Glyphs | Per-pixel Slug endpoint-sign quadratics | **GPU** (Fragment) | Exact zero-leak winding at all DPIs/scales |
| 11 | Primitive Instanced Rasterization | Thousands of instances × millions of pixels | **GPU** (Main Pass) | 1 main graphics pass on ordinary warm frames; 0 built-in compute |
| 12 | `BackdropBlur` (Tile / Dual Kawase) & `GroupLayer` | Multi-tap pixel convolution / offscreen blend | **GPU** (Ordered Pass) | Inserted strictly in painter order at effect boundaries |
| 13 | Video (`CVPixelBuffer`/`DMA-BUF`/`DXGI`), HDR, Cutout Depth | Hardware textures & color-space transforms | **GPU** | Explicit copy fallback when zero-copy unavailable |
| 14 | Application `CustomPass` (Particles, Charts, 3D, Filters) | Arbitrary user parallel workloads | **GPU** (Explicit Ext) | Opt-in compute/graphics extension, decoupled from core UI |

---

## 3. Crate Topology & Compatibility Contract

The **15-crate workspace topology** (`0.2.0`) stays unchanged.

| Crate | Authoritative Responsibility | Removed Legacy Burden |
|---|---|---|
| `octara-core` | Reactive `Tree`, signals, editor, per-window `WindowRuntime` cadence, monotonic `TimedPacket`, intra-crate 4-layer dependency gate (`kernel → ∅`, `model → kernel`, `tree → kernel+model`, `runtime → all`) | Global `AppRuntime::frame_interval` clobbering across windows |
| `octara-pipeline` | Layout, Parley text, CPU animations/scroll/scrollbars/anchors/hit-test/A11y/`PlacementPlan`; `sample()` → `emit(&mut FrameWriter, &mut AssetResolver)` | `GpuEmitter` paging, segment tables, GPU spatial readback |
| `octara-render` | Pure POD ABI (`FrameHeader`, `Transform2D`, `ClipNode`, `ClipShape`, `DrawItem`, param records), write-only `FrameWriter` & read-only `FrameView`, layout/bounds validator, logical asset protocols (`GlyphAtlas` policy, `CurveStore`, `TextureStore`), scoped Tier 1 CPU software rasterizer | `GpuScene`, `PagePool`, `PageId`, `SegmentTable`, `SceneReadFence`, `EpochReclaimer`, `SceneRevisions` diffing |
| `octara-render-metal` | `FrameSlot` ring, UMA mapped typed streams (or RAM staging), physical GPU asset tables, ordered graphics encoding, completion-token retirement | 6-stage compute shaders, Metal ICB, GPU atomic LRU, `snapshots` byte diff (Metal 4 vs 3.2 convergence gated by real P99/capability data) |
| `octara-render-vulkan` | `FrameSlot` ring, Vulkan 1.3 capability profile (no DGC required), RAM → persistently mapped staging → same-submission DMA (or UMA direct), physical GPU asset tables, ordered graphics encoding | `cull.comp`, `stages.comp`, `expand.glsl`, `atlas_prepare.comp`, Vulkan DGC, base-page scrollbar write-back |
| `octara-host-native` | Single-turn `FrameOutcome` window pump, platform-legal swapchain return protocol, generation/seq-tagged `WakeRegistration`, decoupled scanout telemetry, stamped native view transactions | Split `draw()` / global `finish_frames()`, `awaiting_scanout`, Wayland `feedback_pending` draw blocking |
| `octara-inspect` | `HeadlessDriver` (zero GPU dependency for Tier 0), pluggable Tier 1/Tier 2 capture providers, conformance assertions | Direct dependency on `GpuScene` internals |
| `octara`, `octara-kit`, `octara-markdown`, `octara-modules`, `octara-cli` | Declarative views, controls, icons, Markdown, platform modules, CLI harness | **100% Author API Stability** |

### Explicit Compatibility Boundary (`0.3.0`)
- **Guaranteed Stable**: Ordinary `octara`, `octara-kit`, `octara-markdown`, `octara-modules` author APIs, CLI wire protocols (`octara.*/1`), and screenshot semantics.
- **Clean Breaking Upgrade in `0.3.0`** (zero private dual-renderer shims):
  - Low-level GPU extensions (`ShaderEntry`, `GpuComputeExtension`, `ComputePhase::PreCull`, raw `SceneRoot` shaders) migrate to the new `0.3.0` `CustomPass` capability query & binding contract with clear compile/runtime diagnostics and migration examples.
  - `NativeEngine::with_gpu_scene` and `octara-inspect`'s `PaintedCapture` callback migrate from `&GpuScene` to `&FrameView` + `FrameAssets`.
- **Web Host (`octara-host-web`)**: Remains **DOM host + optional WebGPU paint**; shares upper-layer semantics, does not promise bit-exact pixel parity between browser DOM text layout and native Parley.

---

## 4. Direct POD Wire Protocol & Memory Layout (Sign-Off Condition #1)

### 4.1 Core Hot Records (Explicit Alignment, Zero Uninitialized Padding)

Every GPU-consumed record is `#[repr(C, align(16))]`, implements `bytemuck::Pod + Zeroable`, initializes all padding words explicitly to `0`, and is verified by compile-time `size_of` / `align_of` / `offset_of!` assertions plus generated Rust / MSL / GLSL accessors.

```rust
/// 32 bytes — local-to-target 2D affine transform + node opacity.
/// Matrix order: x' = m[0]*x + m[2]*y + m[4], y' = m[1]*x + m[3]*y + m[5].
#[repr(C, align(16))]
pub struct Transform2D {
    pub m: [f32; 6],
    pub opacity: f32,
    pub _pad: u32, // always 0
}

/// 16 bytes — acyclic clip chain node (parent_id == CLIP_ROOT means root / no clip).
/// Invariant: parent_id == CLIP_ROOT || parent_id < self_index.
#[repr(C, align(16))]
pub struct ClipNode {
    pub parent_id: u32,
    pub shape_id: u32,
    pub transform_id: u32,
    pub flags: u32,
}

/// 32 bytes — rounded rectangle clip geometry in ClipNode's local space.
#[repr(C, align(16))]
pub struct ClipShape {
    pub rect: [f32; 4],  // [x0, y0, x1, y1]
    pub radii: [f32; 4], // [tl, tr, br, bl]
}

/// 64 bytes — hot instance record; ZERO 16+16 index bit-packing, ZERO 65,535 cap.
#[repr(C, align(16))]
pub struct DrawItem {
    pub bounds: [f32; 4],   // 16 B: local geometry rect [x0, y0, x1, y1]
    pub kind: u32,          //  4 B: DrawKind enum (0..4) — no flags stuffed into kind
    pub clip_chain_id: u32, //  4 B: index into ClipNode stream (CLIP_ROOT = u32::MAX)
    pub transform_id: u32,  //  4 B: index into Transform2D stream
    pub color: u32,         //  4 B: primary RGBA8 (premultiplied or explicitly tagged)
    pub payload: [u32; 8],  // 32 B: per-kind unpacked schema (table below)
}
```

### 4.2 Per-Kind `DrawItem::payload` Schema Table

Complex or variable-length parameters (multi-stop gradients, complex box shadows, external video color-conversion matrices) are stored in **typed, frame-sealed parameter streams** referenced by a `u32 param_offset` — never forced inline via bit-packing.

| `DrawKind` | `payload[0..8]` Exact Layout | Out-of-Band Param Stream |
|---|---|---|
| `0: Quad` | `[radii_tl_tr_f16, radii_br_bl_f16, border_width_bits, border_color, flags, param_offset, blur_sigma_bits, _pad]` | Optional `GradientParam` (linear/radial stops) or `ShadowParam` via `param_offset` (`NO_PARAM = u32::MAX`) |
| `1: Glyph` | `[atlas_page, uv_min_x_bits, uv_min_y_bits, uv_max_x_bits, uv_max_y_bits, outline_ref, flags, _pad]` | None (direct `R8Unorm` sample; `flags` selects subpixel/coverage mode) |
| `2: Image` | `[texture_slot, uv_min_x_bits, uv_min_y_bits, uv_max_x_bits, uv_max_y_bits, sampler_flags, param_offset, _pad]` | Optional `VideoColorParam` (YUV matrix, transfer function, HDR headroom) via `param_offset` |
| `3: Curve` | `[curve_space_id, first_band, band_count, fill_flags, curve_bounds_x0, curve_bounds_y0, curve_bounds_x1, curve_bounds_y1]` | `curve_space_id`: `0` = frame-transient curve stream, `>0` = persistent `CurveChunk` GPU address/slot |
| `4: Cutout` | `[radii_tl_tr_f16, radii_br_bl_f16, depth_bits, cutout_flags, _pad, _pad, _pad, _pad]` | None (writes hardware cutout depth) |

### 4.3 Separate Typed Append-Only Streams & Upload Storage

Because `Transform2D`, `ClipNode`, `ClipShape`, `DrawItem`, `ParamRecord`, and transient curves (`QuadraticBezier`, `CurveBand`, `u32` indices) arrive **interleaved** during tree traversal, **common ABI does NOT require a single-cursor allocation**:

- **`FrameWriter` (Write-Only API)**:
  - Exposes typed `push_transform`, `push_clip`, `push_draw`, `push_param`, `push_transient_curves`, `push_pass_op`, `push_raster_job`.
  - **Never** returns readable references, indexable `&mut [T]`, or raw mapped pointers into destination storage — eliminating accidental reads from PCIe Write-Combined (WC) BAR memory.
  - All counters, bounds, deduplication, and stack checks live in ordinary cached CPU RAM.
  - Publishes a tiny `FrameHeader` (counts, stream offsets, viewport, scale, finite-value validated) at `seal()`.
- **Storage Implementations Sharing Identical `FrameView`**:
  1. **RAM Streams (`Vec<T>`)**: Properly aligned per type (`Vec<Transform2D>`, `Vec<DrawItem>`, etc.); used by Headless Tier 0/1, Vulkan discrete upload staging source, and fallback overflow.
  2. **Apple UMA Direct Mapped (`MTLStorageMode::Shared`)**: Per-slot typed shared buffers sized from recent high-water marks. On overflow: abort the uncommitted build cleanly (rolling back reservations, §6), grow backing buffers, and replay pure paint — **never silently truncate, never read back from destination**.
  3. **Vulkan Discrete GPU**: Build in ordinary RAM `Vec<T>` → sequential bulk copy to persistently mapped staging (flushed on `nonCoherentAtomSize` boundaries with non-overlapping per-slot regions) → single same-submission DMA `vkCmdCopyBuffer` of exact `used_bytes` + transfer-to-shader barrier. Vulkan UMA may opt into mapped direct streams where memory properties allow (`DEVICE_LOCAL | HOST_VISIBLE | HOST_COHERENT`).
- **Large Static Canvas Escape Hatch**: `PassOp::DrawSpan` addresses ordered draw ranges (`SpanSource::FrameRange(start..end)` initially). If real telemetry later proves 60k+ continuously visible static items exceed frame budget, `SpanSource::StaticBuffer(StaticDrawHandle)` can be added as an explicit opt-in persistent resource without changing `DrawItem` or shaders.
- **Stable Serialization for Replay**: `PassOp` and `RasterJob` are CPU-side Rust types; any persisted headless capture/replay uses an explicit versioned wire encoding alongside resolvable asset payloads/hashes — never raw Rust enum dumps or GPU slot pointers.

---

## 5. ClipChain, Group Opacity & Backdrop Evaluation Semantics (Sign-Off Condition #2)

1. **`ClipChain` Exact Rules**:
   - `CLIP_ROOT = u32::MAX` denotes unclipped. Every non-root `ClipNode` MUST have `parent_id == CLIP_ROOT || parent_id < node_index` (guaranteed acyclic by construction, checked in debug/seal).
   - Local-to-target transform composition follows strict parent-then-local order: `M_world = M_parent * M_local`.
   - Singular transforms (`|det(M)| < 1e-12` or non-finite components) cull the subtree cleanly (zero pixels, non-hittable).
   - **Rotated / Nested Rounded Clips**: Axis-aligned rectangular clips may be intersected on CPU; rotated rectangles or intersecting rounded rectangles are **never** falsely collapsed into one `ClipShape` — they remain chained `ClipNode`s (evaluated identically by CPU hit-testing and GPU fragment shader up to a bounded inline chain depth, e.g. `MAX_INLINE_CLIPS = 8`, spilling cleanly to a mask/stencil `PassOp` if exceeded).
   - Rotated AABBs are used strictly for conservative coarse frustum culling, never final clip edges.
2. **`PassOp` Ordering & Stack Balance**:
   - `PassOp`s are executed strictly in painter order: `DrawSpan`, `BackdropBlur`, `BeginGroup`, `EndGroup`, `CustomPass`.
   - `seal()` validates: every `DrawSpan` is in-bounds of `draws`, every `BeginGroup` has a matching `EndGroup`, and group nesting depth respects a hard cap (falling back gracefully on memory exhaustion without corrupting parent target).
3. **Isolated Group & Backdrop Semantics**:
   - Each `BeginGroup { rect, opacity, clip_chain_id, target_format, flags }` allocates/reuses a scratch render target sized to the clipped group ROI (from an active-stack scratch pool), establishes its coordinate origin and color space, and renders children into it.
   - Group `opacity` is multiplied **exactly once** when compositing the group back onto its parent target (never distributed onto overlapping children).
   - **Backdrop Sampling Domain**: By default, a `BackdropBlur` inside an isolated group reads the **already-drawn prefix of its current target** (enclosing ROI expanded by `ceil(3 * sigma_px)` blur halo, intersected with target bounds and respected by clip). Reading through to a parent backdrop requires an explicit opt-in flag.
   - Interleaved blurs split `DrawSpan`s cleanly so Blur #2 always samples the output after Blur #1 and any intervening content.

---

## 6. Rollbackable `emit` Transaction & Bounded Persistent Assets (Sign-Off Condition #3)

### 6.1 `emit` as a Rollbackable Reservation Transaction
Because `emit(&mut FrameWriter, &mut AssetResolver)` reserves glyph slots, queues raster jobs, and acquires external video leases, it runs inside an explicit **`FrameReservation`** transaction:
- **Commit (on successful GPU submit)**: Promotes reserved resources into active submitted state bound to that submission's `CompletionToken`.
- **Rollback (on mapped-stream overflow replay, `Prepared` overwrite/cancellation, acquire failure, or encode error)**: Undoes or cleanly releases uncommitted reservations and video leases — **an aborted/overwritten `Prepared` frame NEVER marks unrasterized glyph slots as `Ready`!**
- **Idempotent Replay**: Overflow replay starts from a clean rolled-back reservation state, never double-booking jobs or leaking leases.

### 6.2 Shared CPU `GlyphAtlas` Policy (Device-Scoped Physical Pages)
- **Logical Key**: `(FontInstanceKey, glyph_id, ResolutionTier)` — where `FontInstanceKey` captures face identity, variable-font axes, synthetic bold/italic, and `ResolutionTier` uses a small fixed set of normalized raster resolutions (e.g. `32px` / `64px` fixed cell tiers, **not** raw continuous `PhysicalPx × SubpixelBin`, preventing key explosion during smooth zoom). Color glyphs take the independent `Image` path.
- **Physical Storage**: Lazy-allocated `2048 × 2048` `R8Unorm` texture pages (4 MiB/page) owned per GPU device.
- **Explicit Residency States**:
  - `Missing` → if outline is cached, reserve slot & enqueue `RasterJob` as `Scheduled { device_gen, slot_gen, batch_id }`; if outline is still extracting on background worker, register `WakeRegistration` (§7).
  - `Scheduled` → safe to sample in the **producing submission** after Pass 0's subresource barrier; for a **different window B** hitting a slot `Scheduled` by **window A** whose `Prepared` frame is later cancelled:
    - Window B MUST NOT sample uninitialized texels and MUST NOT wait forever on A.
    - If A's batch is not yet submitted, B either adopts production into its own batch or renders via Slug analytic fallback on that tick; if A's batch is already submitted on the same ordered queue, B may rely on proven queue submission order (or explicit semaphore across queues).
  - `Ready { device_gen, slot_gen }` → safe for any window to sample directly (0 Pass 0 work on warm frames).
- **Subresource Ordering & Eviction**:
  - Appending new glyphs into an existing atlas page synchronizes Pass 0 writes against prior-frame reads per backend texture rules.
  - On `MemoryPressure::Critical` or soft budget cap: freeze new page growth, evict whole unreferenced pages once their last reader completes, and seamlessly render non-resident glyphs via `DrawItem::Curve` (Slug analytic fallback) — **correctness is 100% decoupled from atlas residency**.
  - On device loss: discard all old-generation entries immediately without waiting for dead completions.

### 6.3 Reclaimable `CurveStore` & `TextureStore`
- **`CurveStore`**: Persistent font-face and icon outlines are stored in immutable per-asset `Arc<CurveChunk>` allocations (curves + bands + indices). When an asset loses all CPU references or `MemoryPressure::Critical` hits, its GPU copy is marked reclaimable and freed once its last in-flight reader finishes. Dynamic `<canvas>` paths write into the per-frame transient curve streams (and oversized idle ring slots are replaced/shrunk under `Critical` pressure).
- **`TextureStore`**: Static images hold bindless slots retired by last-reader completion. External video textures track per-frame acquire/release sync, plane/format/color-space metadata, and explicit copy fallback whenever zero-copy import is unavailable.

---

## 7. Host Lifecycle, Three Release Vouchers & Platform Edges (Sign-Off Conditions #4 & #6)

### 7.1 `FrameSlot` State Machine & Three Distinct Vouchers
```text
FrameSlot: Free ──(begin_frame)──▶ Prepared (exclusive lease)
              ▲                       │           │
              │ (cancel / drop) ◀─────┘           │ (submit)
              │                                   ▼
              └──────────(GPU complete)────── Submitted(GpuCompletionToken)
```
- **Default Concurrency**: **1 active `Submitted` GPU frame + CPU freely preparing/overwriting the latest `Prepared` frame** (zero CPU write stalls, zero added multi-frame input queue latency at 120 Hz). Opening a 2nd in-flight submission is gated strictly on measured latency/frame-pacing data.
- **Three Separate Vouchers (NEVER conflated!)**:
  1. **`GpuCompletionToken`**: Unlocks `FrameSlot` ring bytes and backend staging/transient buffers.
  2. **`PresentReleaseToken`**: Signals OS compositor/presentation engine release of the swapchain/drawable (and underlay release).
  3. **`ExternalConsumerToken`**: Tracks external video producer/decoder release and cross-window/offscreen capture readers.
- **Platform-Legal Resource Return**: Unsubmitted drawables execute the platform's legal return protocol (e.g., releasing an acquired Vulkan swapchain image cleanly rather than assuming Rust `Drop` returns it to the presentation engine). Submit failure vs present failure are accounted separately; resources already handed to the GPU never enter the uncommitted rollback path.

### 7.2 Single-Turn Window Pump & `WakeRegistration`
- Every display tick executes for that single window (`tick_window(id, pulse)`):
  1. Drain coalesced `TimedPacket`s (monotonic platform timestamps normalized at OS ingress against clock origin, wrap, suspend/resume, and out-of-order samples; coalesced packets retain `[first_ts, last_ts]`).
  2. Run `octara-pipeline::sample(viewport, scale, monotonic_t)` using the window's own `WindowRuntime::frame_interval` (eliminating 60 Hz / 120 Hz dual-window interference).
  3. Execute `emit` inside `FrameReservation` → acquire drawable → encode → present in the same turn.
- **Explicit Result (`FrameOutcome`)**:
  - `Submitted(FrameStamp)`
  - `Waiting(WakeRegistration)` — carries `(WindowId, device_gen, surface_gen, request_seq)` so stale resizes or superseded outline workers on the same device are safely ignored; callers ALWAYS **re-check readiness after registering** to close the "completed before registered" race.
  - `Idle` (zero new app submissions on static screens; volatile video / custom passes explicitly request next tick)
  - Reconfigure handled as an explicit continue-or-wait branch.
- **Timestamp Discipline**: Explicitly separate `sampled`, `submitted`, and `observed-presented` stamps. AccessKit updates and OS native view `PlacementPlan` transactions bind strictly to the **submitted** `FrameStamp` — never to a discarded `Prepared` snapshot.

### 7.3 Platform Native Edge Matrix

| Platform | Window / Input / A11y | Graphics Backend | Current / `0.3.0` Status |
|---|---|---|---|
| **macOS / iOS** | AppKit / UIKit, `CAMetalDisplayLink` same-turn present, Vibrancy, IME, AccessKit, CoreVideo | `octara-render-metal`: UMA mapped typed streams, Tile/Dual-Kawase Blur, DisplayP3/EDR (Metal 4 vs 3.2 convergence decided by P99 & capability benchmarks) | **First-class in `0.3.0`** |
| **Linux** | Wayland (`wl_callback` for frame pacing, decoupled `wp_presentation_feedback` for scanout telemetry & underlay sync), DMA-BUF, IME, AT-SPI | `octara-render-vulkan`: **Explicit Vulkan 1.3 capability profile** (descriptor indexing, BDA, timeline semaphore, dynamic rendering, sync2 — removing DGC & unused bits from required set; HDR/external-mem/local-read probed separately) | **First-class in `0.3.0`** |
| **Windows** | **Win32 native host** (HWND, DPI, Win32 IME, UIA AccessKit, device loss/recovery) | **Win32 + Vulkan 1.3 first** (with early DXGI / DirectComposition interop prototype gate for transparent windows, video sharing, & hybrid GPUs; native **D3D12** kept as a data-triggered follow-up only if Vulkan interop fails latency/copy gates) | **Planned** (explicitly tracked post-`0.3.0` core cutover; current stub honestly marked unavailable until real Win32 lands) |
| **Web** | Native DOM host (text, IME, a11y, tiny Wasm) | Optional WebGPU canvas consuming identical `FrameView` POD streams | **First-class DOM + optional WebGPU** |

---

## 8. 3-Tier Headless Rendering Architecture (Sign-Off Condition #5)

| Tier | Implementation | GPU / Driver Required? | Role & Contract |
|---|---|---|---|
| **Tier 0 · Logic & Geometry Headless** | `HeadlessDriver` + `octara-pipeline::sample()` + `NullWriter` (or RAM writer for `DrawItem` order assertions) | **Zero** (hard `0.3.0` gate: neither crate deps nor runtime require graphics drivers) | Exact same layout, virtualization, scroll/spring physics, hit-test, selection/caret, AccessKit, and `PlacementPlan` as live windows. `NullWriter` never swallows ticks, wake registrations, or layout side effects. |
| **Tier 1 · Scoped Pure-Rust Reference Rasterizer** | Optional `octara-render::software` consuming RAM `FrameView` + software `GlyphAtlas` (independent of GPU completions) | **Zero** | Deterministically rasterizes `Quad` (solid/rounded/border/gradient), `AtlasGlyph`, `Image`, and `SlugCurve` (paired with an independent high-precision curve oracle in tests). **Explicitly reports `Partial / Unsupported`** on `BackdropBlur`, HDR Video, Native Cutout, or `CustomPass` — never silently draws transparent as "success". |
| **Tier 2 · Persistent Offscreen GPU Session** | Same `octara-render-metal` / `octara-render-vulkan` backend targeting offscreen `RenderTarget::Texture` | Real Metal / Vulkan (or `lavapipe`) | Multi-frame GPU verification of interleaved blurs, video, atlas eviction, `MemoryPressure::Critical`, and device recreation (note: does not replace live compositor / `CAMetalDisplayLink` scanout tests). |

---

## 9. Phased Execution Roadmap & Hard Verification Gates

### Step 0 — `0.2.1` (Immediate P1 Fix Release + Baseline Freeze)
**Unblocked immediately** (do not delay P1 fixes on unrelated cleanup):
1. Fix all 4 confirmed P1 bugs:
   - Wayland cold-glyph wake loss (`outlines.rs` + `wayland/presentation.rs`) & decouple `feedback_pending` from next-tick admission.
   - Vulkan font-table swap stale `GlyphInstance` (`glyphs.rs` + `outlines.rs`).
   - Metal static page stale `chunk_id` (publish `chunk_count` in `SceneRoot` and bounds-check in shader).
   - Vulkan scrollbar `axis` bitmask (`axis & 1u`, unpacking `axis`/`flags`/`mode` into existing 16B `ScrollbarDesc` padding) + `Always` mode idle spin fix.
2. Fix `curves.rs::close_contours` implicit close after `ClosePath` (`M ... Z L ... L ...`).
3. Add cross-backend ABI table-driven tests, Wayland fake-clock cold-glyph wake test, and incremental font-swap / chunk-clear pixel regressions.
4. Freeze comparable Release baseline metrics (1k / 6k / 60k visible items, 100k logical virtual rows, single giant paragraph resize, cold CJK, dual-window 60/120 Hz, 2-layer interleaved blur, HDR video, real macOS ARM64 Release 120 Hz scroll input→present→scanout P50/P95/P99/P99.9 + missed targets).
5. Evaluate `octara-core` intra-crate 4-layer gate & `octara-kit`/`octara-modules` minimal feature hygiene independently (include if clean and zero-risk, otherwise land in `0.3.0-M1`).

### Step 1 — `0.3.0-M1`: Core POD ABI, RAM Streams, CPU Control Plane & Single-Turn Host
- Implement `octara-render` POD ABI (§4) with compile-time size/align/offset assertions, generated Rust/MSL/GLSL accessors, `ClipNode` chain, write-only RAM `FrameWriter`, read-only `FrameView`, and `FrameReservation` rollback transaction.
- Implement `octara-pipeline::sample()` CPU physics/scroll/scrollbars/anchors/clip/hit-test/`PlacementPlan` + `emit()` in shadow mode against `0.2.1` and independent reference scenes (verifying 0 full-list scans and 0 text reshaping on pure scroll).
- Land `octara-host-native` single-turn `FrameOutcome` pump, per-window `WindowRuntime::frame_interval`, `TimedPacket` monotonic timestamps, and generation/seq-tagged `WakeRegistration`.
- Pass **Tier 0 Headless** gate (100% identical geometry between `NullWriter` and RAM writer, zero GPU deps).

### Step 2 — `0.3.0-M2`: Unified Metal & Vulkan Backends + Shared `GlyphAtlas` + Tier 2 Offscreen
- Wire both `octara-render-metal` and `octara-render-vulkan` (explicit Vulkan 1.3 profile) to consume the identical RAM `FrameView`.
- Implement shared CPU `GlyphAtlas` policy (§6.2), reclaimable `CurveStore` (§6.3), `BeginGroup`/`EndGroup`, interleaved `BackdropBlur`, video/cutout occlusion, and the new `0.3.0` `CustomPass` extension API.
- Pass **Fault-Injection & Conformance Suite** on both backends:
  - 65,536 clips/transforms boundary test
  - Red/blue overlapping translucent children inside a translucent parent group
  - Nested rotated rounded clips & 2 interleaved blurs
  - Cross-window glyph reservation cancel (Window A cancels while Window B hits), submit failure, delayed completion, `MemoryPressure::Critical`, device loss & recreation, worker-beats-wake-registration
  - Tier 2 multi-frame offscreen GPU verification.

### Step 3 — `0.3.0-M3`: Direct Mapped Fast Path, Tier 1 Software Rasterizer & Legacy Deletion
- Enable Metal UMA mapped typed streams (with overflow rollback + replay) and verify pixel parity & P50/P95/P99 against RAM streams on real macOS ARM64 Release 120 Hz scrolling.
- Deliver scoped **Tier 1 Pure-Rust CPU Software Rasterizer** + independent high-precision curve oracle tests + honest `Partial/Unsupported` status reporting.
- Validate downstream apps & Inspect migration; **delete the legacy 6-stage compute stack** (`GpuScene`, `PagePool`, `SegmentTable`, `SceneReadFence`, `EpochReclaimer`, Metal ICB, Vulkan DGC, `stage1`/`stage15`/`glyph_allocate`) once all live 120 Hz tail-latency, memory, and 3-tier headless gates pass.
- Publish **`Octara 0.3.0`**, then proceed with the real **Win32 + Vulkan** native Windows host & DXGI/DirectComposition interop prototype.
