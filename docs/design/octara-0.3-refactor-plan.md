# Octara 0.3.0 Detailed Refactor Plan

> **Companion Spec**: `docs/design/octara-0.3-architecture-spec.md` (on `origin/design-docs`)
> **Base Commit**: `0722ec0b` (`Octara 0.2.0` on `upstream/main` & `origin/main`, 15 publishable crates live on crates.io)
> **Release Policy**: Skip `0.2.1`; build `0.3.0` directly and notify downstream only after `0.3.x` stabilizes and publishes.
> **Workspace**: `/Users/devxiyang/code/octoii-works/octara` (branch `main`; keep `origin/dev` and `origin/design-docs` untouched when pushing `main` / release tags; never commit internal `docs/`, `AGENTS.md`, or `skills/` onto `main`!)

---

## Global Rules & Constraints
- **Zero backward-compatibility shims / zero legacy dual-engine retention** once exit gates pass.
- **Strictly English** in all repository source code, comments, README, and commits.
- **Zero commercial/closed-source references** anywhere in the repo, tests, or commits.
- **Strict verification at every milestone**: `cargo fmt --all -- --check`, `python3 tools/check_layers.py`, `python3 tools/check_profiles.py`, `cargo clippy --workspace --all-targets -- -D warnings`, macOS real Metal GPU tests (`OCTARA_REQUIRE_GPU=1`), Vulkan `lavapipe` tests in `octara-vulkan` Lima VM, iOS Simulator check, Wasm checks, CLI integration + `OCTARA_VERIFY_RELEASE_API=1`, and `cargo publish --workspace --dry-run --locked`.
- **Disk hygiene**: Clean temporary build caches if free space drops below 40 GiB (currently ~207 GiB free).

---

## Phase 0 — Freeze `0.2.0` Release Baseline (No `0.2.1` Release)

**Objective**: Capture comparable Release baseline metrics directly on `0.2.0` (`0722ec0b`) before switching to `0.3.0`, without spending engineering effort patching legacy 6-stage compute code that M3 deletes.

- Record reproducible Release baseline metrics on `0722ec0b` for:
  - 1k / 6k / 60k visible primitives
  - 100k logical virtual list fast scroll (preserving existing `hot_frame.rs` P99/P99.9 measurement harness)
  - Single giant paragraph resize
  - Cold CJK text burst
  - Dual-window 60/120 Hz, 2 interleaved backdrop blurs, HDR video
  - Real macOS ARM64 Release interactive scroll P50/P95/P99/P99.9 CPU prepare, GPU time, upload bytes, missed display targets, input→present→scanout latency.
- **Carry-Forward Requirements into `0.3.0` M1/M2**:
  - Fix `render/octara-render/src/curves.rs::close_contours` (mark `open = true` on `LineTo`/`QuadTo`/`CurveTo` after `ClosePath` so `M ... Z L ... L ...` closes implicitly; add NonZero/EvenOdd unit tests).
  - Fix Wayland cold-glyph wake loss (`outlines.rs` + `wayland/presentation.rs`) & decouple `wp_presentation_feedback` from `wl_callback` next-tick admission (verified via fake-clock static-window test).
  - Keep end-to-end semantic regressions in `0.3.0` M2 for font-table replacement, bounds/visibility invalidation, and `(Vertical | Horizontal) × (Idle | Hover/Engaged | Drag | Always)` scrollbar geometry + idle zero-submission checks.

---

## Phase 1 — `Octara 0.3.0-M1`: Core POD ABI, Typed Streams, CPU Control Plane & Single-Turn Host

**Objective**: Establish the clean `0.3.0` core wire protocol, CPU single-source-of-truth geometry pipeline, single-turn host pump, and Tier 0 Headless gate — **verified in shadow mode against `0.2.1` and independent reference fixtures before switching live rendering**.

### 1.1 `octara-core` Hardening
- **Per-Window Cadence**: Move `frame_interval` and scroll track pacing from global `AppRuntime` (`core/octara-core/src/runtime/app.rs:417`) into per-window `WindowRuntime`. Derive shared `text_stream_interval` cleanly (e.g. minimum active window interval without clobbering individual windows).
- **Intra-Crate 4-Layer Gate**: Add module-level dependency checks in [tools/check_layers.py](/Users/devxiyang/code/octoii-works/octara/tools/check_layers.py) enforcing `kernel → ∅`, `model → kernel`, `tree → kernel + model`, `runtime → kernel + model + tree` inside `octara-core`.
- **Feature Hygiene**: Clean up `octara-kit` unconditional `octara-core` build-dep when `icons` is disabled, split `octara-modules`'s blanket `web-sys` features per module, and add minimal-feature budgets to [tools/check_profiles.py](/Users/devxiyang/code/octoii-works/octara/tools/check_profiles.py).

### 1.2 `octara-render` Direct POD ABI & Typed Append-Only Streams
Create new module hierarchy under `render/octara-render/src/frame/` (coexisting cleanly until M3 retires legacy `pages.rs` / old `abi.rs`):
- `frame/abi.rs`:
  - `FrameHeader`, `Transform2D` (32B, explicit `_pad: u32 = 0`), `ClipNode` (16B, `parent_id`, `shape_id`, `transform_id`, `flags`, `CLIP_ROOT = u32::MAX`), `ClipShape` (32B), `DrawItem` (64B: `bounds[4]`, `kind`, `clip_chain_id`, `transform_id`, `color`, `payload[8]`), `DrawKind` (`Quad=0`, `Glyph=1`, `Image=2`, `Curve=3`, `Cutout=4`), typed out-of-band `GradientParam`, `ShadowParam`, `VideoColorParam`, `CurveSpaceId`.
  - Extend [render/octara-render/build.rs](/Users/devxiyang/code/octoii-works/octara/render/octara-render/build.rs) to emit exact Rust/MSL/GLSL struct definitions, per-kind payload accessors, ABI hash, and compile-time `size_of` / `align_of` / `offset_of!` assertions.
- `frame/ops.rs`:
  - `PassOp` (`DrawSpan`, `BackdropBlur`, `BeginGroup`, `EndGroup`, `CustomPass`), `GlyphRasterJob`, plus explicit versioned wire codec for headless capture/replay (never raw enum dumps).
- `frame/writer.rs` & `frame/view.rs`:
  - Write-only `FrameWriter` trait (`push_transform`, `push_clip_node`, `push_clip_shape`, `push_draw`, `push_param`, `push_transient_curves`, `push_pass_op`, `push_raster_job`, `seal()`) — **never returns readable references or indexable destination slices**.
  - `RamFrameWriter` backed by properly aligned `Vec<T>` per stream + `NullFrameWriter` (Tier 0).
  - Read-only `FrameView` with `validate()` checking finite values, acyclic `ClipNode` (`parent_id < idx`), in-bounds `DrawSpan`s, balanced `BeginGroup`/`EndGroup`, and checked offset+count×stride.
- `frame/assets.rs`:
  - `FrameReservation` rollbackable transaction API (`reserve_glyph`, `lease_texture`, `commit(CompletionToken)`, `rollback()`).
  - Shared CPU `GlyphAtlasPolicy` (`(FontInstanceKey, glyph_id, ResolutionTier)` → `Missing | Scheduled { device_gen, slot_gen, batch_id } | Ready { device_gen, slot_gen }`, cross-window adoption/Slug-fallback on producer cancel).
  - Per-asset reclaimable `CurveStore` (`Arc<CurveChunk>`).
- **Tests (M1 Exit Gate)**:
  - Static layout assertions + per-kind payload roundtrip fixture tests + **65,536 clips/transforms boundary test**.
  - `ClipNode` cycle rejection, singular matrix culling, unbalanced `BeginGroup`/`EndGroup` rejection.

### 1.3 `octara-pipeline` CPU Control Plane (`sample()` + `emit()`)
- Add `SampledFrame` produced by `NativeEngine::sample(viewport, scale, monotonic_time)`:
  - Evaluates all active scroll/spring/momentum/caret/scrollbar/anchor animations on CPU in one pass.
  - Builds authoritative `HitWorld` (using the exact same logical `ClipNode` chain as GPU!), `AccessibilityCommit`, and stamped `PlacementPlan` for native views/cutouts.
  - Keeps Parley shaping, line-break, and visible-run caches cleanly separated so pure scroll triggers **zero text reshaping and zero full-list traversal**.
- Add `emit(&self, writer: &mut dyn FrameWriter, resolver: &mut dyn AssetResolver)` emitting `Transform2D`, `ClipNode`/`ClipShape`, flat leaf-cached `DrawItem`s (caching logical asset IDs + local geometry, never stale `atlas_uv`/`clip_idx`), and ordered `PassOp`s.
- **Shadow Verification Gate**:
  - Compare `sample()` geometry against `0.2.1` and independent reference fixtures across: visible item order, transforms, nested rotated rounded clips, hit-test, caret/selection, scrollbars, anchors, native placements, pure-scroll zero-reshape, and idle zero-wake.

### 1.4 `octara-host-native` Single-Turn Pump & Input Timestamps
- Refactor `FrameInput` into a single `Vec<TimedPacket>` preserving platform monotonic timestamps (`[first_ts, last_ts]` on coalesced wheel/gesture bursts), normalized at macOS (`NSEvent.timestamp`), iOS (`UITouch.timestamp`), and Wayland (`wl_pointer`/`wl_touch` time) ingress.
- Replace split `HostWindow::draw()` + global `Shell::finish_frames()` with a single-owner per-window pump returning `FrameOutcome::{Submitted(FrameStamp), Waiting(WakeRegistration), Idle}` (plus explicit reconfigure branch).
- `WakeRegistration` carries `(WindowId, device_gen, surface_gen, request_seq)` with mandatory re-check-after-register.
- Enforce three distinct release vouchers (`GpuCompletionToken`, `PresentReleaseToken`, `ExternalConsumerToken`) and platform-legal unsubmitted swapchain return protocol.
- Bind AccessKit and native view `PlacementPlan` strictly to `submitted` `FrameStamp` (never to discarded `Prepared` snapshots).
- **Exit Gate**:
  - 60 Hz / 120 Hz dual-window fake-clock isolation test.
  - Immediate vs delayed-batch input inertia velocity equivalence test.
  - **Tier 0 Headless** gate: `octara-inspect` runs with zero GPU crate dependencies; `NullWriter` and `RamFrameWriter` produce 100% identical layout, hit-test, selection, a11y, and `PlacementPlan` outputs.

---

## Phase 2 — `Octara 0.3.0-M2`: Unified Metal & Vulkan Backends + Shared `GlyphAtlas` + Tier 2 Offscreen

**Objective**: Both native GPU backends consume the **exact same RAM `FrameView`** with the shared CPU `GlyphAtlas` policy, ordered `PassOp` execution, new `0.3.0` `CustomPass` API, and persistent Tier 2 offscreen headless — passing full fault injection before any mapped-direct optimization or legacy deletion.

### 2.1 `octara-render-metal` Clean 2-Pass Graphics Renderer
- Implement `FrameSlot` ring (`Free → Prepared → Submitted(GpuCompletionToken) → Free`, default 1 active `Submitted` + overwritable `Prepared`).
- Clean graphics shaders consuming generated `frame_abi.h`:
  - `glyph_raster.metal` (Pass 0, runs **only** when `!raster_jobs.is_empty()`): Slug curves → `2048² R8Unorm` atlas page, followed by explicit render-to-sample barrier.
  - `main_render.metal` (Pass 1): Uber-instanced graphics shader handling `Quad` (+ out-of-band `GradientParam`/`ShadowParam`), `Glyph`, `Image` (+ `VideoColorParam`), `Curve` (Slug exact endpoint-sign quadratics, supporting both frame-transient and persistent `CurveChunk` spaces), `Cutout`, and inline `ClipNode` chain evaluation.
  - `effects_render.metal`: `BeginGroup`/`EndGroup` active-stack scratch target pool (group opacity applied ONCE on composite back to parent), interleaved `BackdropBlur` (Tile Fetch / Dual Kawase reading current target prefix with `ceil(3*sigma)` halo).
  - Clean `0.3.0` `CustomPass` hook (explicit graphics/compute extension with capability query, decoupled from core UI).

### 2.2 `octara-render-vulkan` Clean 2-Pass Graphics Renderer (Explicit Vulkan 1.3 Profile)
- Explicit **Vulkan 1.3 capability profile** in `capabilities.rs` / `context.rs`: keep descriptor indexing, BDA, timeline semaphore, dynamic rendering, sync2; **drop DGC and unused compute features from required bits**; probe HDR, external memory/DMA-BUF, and local read separately.
- Implement `FrameSlot` ring with **RAM → sequential copy to persistently mapped staging (aligned to `nonCoherentAtomSize`, non-overlapping per-slot regions) → same-submission DMA `vkCmdCopyBuffer` + transfer-to-shader barrier**.
- Matching GLSL shaders consuming generated `frame_abi.glsl` (`atlas.vert/frag`, `main.vert/frag`, `backdrop.vert/frag`) implementing identical `DrawKind`, `ClipNode` chain, `BeginGroup`/`EndGroup`, interleaved `BackdropBlur`, and `CustomPass`.
- Legal Vulkan swapchain image return protocol on cancelled/failed `Prepared` frames.

### 2.3 Shared `GlyphAtlas`, Reclaimable `CurveStore` & Tier 2 Offscreen Headless
- Wire `GlyphAtlasPolicy` (`Scheduled` vs `Ready`, cross-window cancel adoption/fallback, subresource ordering, lazy 4 MiB pages, pressure eviction + Slug fallback) across both Metal and Vulkan.
- Wire `CurveStore` (`Arc<CurveChunk>` reclamation on drop/`Critical`) and `TextureStore` (explicit video acquire/release sync + copy fallback).
- Wire **Tier 2 Persistent Offscreen GPU Headless** (`RenderTarget::Texture` on persistent `Metal`/`Vulkan` session) into `octara-inspect`.

### 2.4 M2 Exit Gate (Mandatory on Both Metal & Vulkan `lavapipe`)
- **Visual Conformance**:
  - Red/blue overlapping translucent children inside a translucent parent group (verifying group opacity applied once, outer region untouched).
  - Nested rotated rounded clips (verifying exact logical clip chain, zero AABB leak).
  - 2 interleaved `BackdropBlur`s (verifying Blur #2 samples post-Blur #1 prefix).
  - Fractional pixels, `8pt ↔ 40pt` forward/reverse order sharpness, DPI switch, font-table replacement, Phosphor & stroked `PLUS` zero ray leak, `M ... Z L ...` implicit close.
  - Video external texture + native cutout occlusion + `0.3.0` `CustomPass` compute/graphics extension.
- **Fault Injection**:
  - Cross-window glyph reservation cancel (Window A reserves, Window B hits, A cancels → B produces or falls back to Slug; zero uninitialized texels, zero hang).
  - Submit failure & present failure separate accounting (no double-cancel of submitted resources).
  - Delayed GPU completion, `MemoryPressure::Critical` during continuous animation, device loss & full recreation, worker-completes-before-wake-registration.

---

## Phase 3 — `Octara 0.3.0-M3`: Direct Mapped Fast Path, Tier 1 CPU Software Rasterizer & Legacy Deletion

**Objective**: Enable zero-copy UMA mapped streams, deliver the scoped pure-Rust Tier 1 headless rasterizer, verify real-device 120 Hz tail latency against `0.2.1` baselines, delete the old 6-stage compute stack completely, and publish `Octara 0.3.0`.

### 3.1 Zero-Copy Mapped Fast Path (UMA)
- Add `MappedMetalFrameWriter` writing directly into per-slot `MTLStorageMode::Shared` typed stream buffers (pre-sized from high-water mark; overflow rolls back `FrameReservation`, grows backing, and replays pure `emit`; idle oversized slots shrink/replace on `MemoryPressure::Critical`).
- Add opt-in Vulkan UMA mapped stream path where `DEVICE_LOCAL | HOST_VISIBLE | HOST_COHERENT` is advertised (discrete GPUs stay on RAM → Staging → DMA).
- **Parity & Latency Gate**: Assert identical pixels between RAM path and Mapped path; compare P50/P95/P99/P99.9 CPU prepare, GPU time, upload bytes, missed targets, and input→present→scanout against the frozen `0.2.1` baseline on real Apple Silicon macOS ARM64 Release 120 Hz scrolling.
- Decide Metal 4 vs Metal 3.2 convergence strictly on measured P99, HDR, and framebuffer-fetch coverage data.

### 3.2 Scoped Tier 1 Pure-Rust CPU Software Rasterizer (`octara-render::software`)
- Implement deterministic pure-Rust rasterizer consuming RAM `FrameView` + independent CPU software `GlyphAtlas`:
  - Supports `Quad` (solid, rounded, border, linear gradient), `AtlasGlyph`, `Image` (controlled RGBA), and `SlugCurve` (paired in tests with an independent high-precision f64 curve-intersection / supersampling oracle!).
  - Explicitly defines premultiplied alpha, sRGB encode/decode, edge coverage, and texture filtering rules.
  - **Honest Capability Reporting**: When encountering `BackdropBlur`, HDR Video, Native Cutout, or `CustomPass`, explicitly returns `CaptureOutcome::Partial { unsupported: ... }` (or delegates to Tier 2 when caller requests full painted capture) — never silently renders transparent as "ok".
- Wire into `octara-inspect` & `octara-cli` so zero-GPU CI containers and AI agents can capture deterministic PNGs.

### 3.3 Legacy Deletion & `Octara 0.3.0` Release
- Migrate `octara-inspect` capture callback (`&FrameView` + `FrameAssets`), `octara-cli` skill/API catalog, and all workspace examples/apps (`apps/chat`, `examples/`) + verify real downstream compilation & runtime.
- **Delete the entire legacy 6-stage compute stack**:
  - `render/octara-render/src/pages.rs`, `pages/storage.rs`, old `SceneRoot`/`PagePool`/`SegmentTable`/`EpochReclaimer`/`SceneReadFence`
  - `render/octara-render-metal`: `cull.rs`, `scene/` (old), `compute.rs`, `stage1_motion_spatial.metal`, `stage15_expand.metal`, `stage2_cull_icb.metal`, `glyph_atlas.metal` (old atomic LRU), `pressure.rs` (old volatile gymnastics)
  - `render/octara-render-vulkan`: `dgc.rs`, `prefix.rs`, `scene/segments.rs`, `cull.comp`, `stages.comp`, `expand.glsl`, `atlas_prepare.comp`, `backdrop_ranges.comp`, `extension_ranges.comp`
  - `render/octara-pipeline/src/gpu_emit/` (old paged emitter)
- Run full release gates across all 15 crates (Metal + Vulkan `lavapipe` + Tier 0/1/2 Headless + iOS Sim + Wasm + CLI + `cargo publish --workspace --dry-run --locked`), commit & tag `0.3.0`, push `upstream/origin`, publish 15/15 crates to crates.io, and notify downstream.

---

## Phase 4 — Post-`0.3.0` Hardening & Platform Parity Backlog

Tracked deliberately after `0.3.0` stabilizes so the core cutover stays focused, while capturing the 3 real-world capability gaps vs mature desktop frameworks (e.g., GPUI):

1. **First-Class Native Windows Host (`Win32 + Vulkan 1.3`)**:
   - Replace the current placeholder `hosts/octara-host-native/src/os/windows/mod.rs` stub with a real native Win32 host (HWND lifecycle, per-monitor DPI, Win32 IME, UIA AccessKit, monotonic input timestamps, device loss/recovery) backed by `octara-render-vulkan` (1.3 profile).
   - Run an early **DXGI / DirectComposition interop prototype gate** testing transparent windows, hybrid integrated/discrete GPUs, HDR/SDR switching, video sharing, and child views.
   - Keep native **Direct3D 12** strictly as a data-triggered follow-up if and only if Vulkan interop on target Windows hardware repeatedly requires cross-adapter copies or misses latency/coverage gates.

2. **Low-DPI (1× Non-Retina) Text Crispness — Hinting & Subpixel Rendering**:
   - While GPU Slug rasterization is razor-sharp on 2×/3× Retina macOS/iOS displays, 1× 1080p desktop monitors benefit noticeably from grid-fitted hinting and LCD subpixel anti-aliasing.
   - Add an opt-in low-DPI text quality path inside the shared `GlyphAtlas` (e.g., skrifa auto-hinting + subpixel coverage masks or OS-assisted rasterization on 1× displays) without breaking the unified `FrameView` contract.

3. **Real-World OS Edge-Case Polish (Linux / Windows / macOS Desktop Hardening)**:
   - Systematically harden everyday desktop rough edges discovered through real production apps: Linux desktop-environment matrix (Wayland fractional scaling, X11 fallback/compatibility if needed, CJK IME candidate-window positioning across GNOME/KDE/Hyprland), hybrid-GPU driver quirks, multi-monitor mixed-DPI window dragging, multi-window focus/activation, and native drag-and-drop / clipboard edge cases.
