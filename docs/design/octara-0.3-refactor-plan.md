# Octara 0.2.1 & 0.3.0 Detailed Refactor Plan

> **Companion Spec**: `docs/design/octara-0.3-architecture-spec.md` (on `origin/design-docs`, commit `fd609eb4`)
> **Base Commit**: `0722ec0b` (`Octara 0.2.0` on `upstream/main` & `origin/main`, 15 publishable crates live on crates.io)
> **Workspace**: `/Users/devxiyang/code/octoii-works/octara` (branch `main`; keep `origin/dev` and `origin/design-docs` untouched when pushing `main` / release tags; never commit internal `docs/`, `AGENTS.md`, or `skills/` onto `main`!)

---

## Global Rules & Constraints
- **Zero backward-compatibility shims / zero legacy dual-engine retention** once exit gates pass.
- **Strictly English** in all repository source code, comments, README, and commits.
- **Zero commercial/closed-source references** anywhere in the repo, tests, or commits.
- **Strict verification at every milestone**: `cargo fmt --all -- --check`, `python3 tools/check_layers.py`, `python3 tools/check_profiles.py`, `cargo clippy --workspace --all-targets -- -D warnings`, macOS real Metal GPU tests (`OCTARA_REQUIRE_GPU=1`), Vulkan `lavapipe` tests in `octara-vulkan` Lima VM, iOS Simulator check, Wasm checks, CLI integration + `OCTARA_VERIFY_RELEASE_API=1`, and `cargo publish --workspace --dry-run --locked`.
- **Disk hygiene**: Clean temporary build caches if free space drops below 40 GiB (currently ~207 GiB free).

---

## Phase 0 — `Octara 0.2.1` (Fast P1 Fix Release + Baseline Freeze)

**Objective**: Immediately ship fixes for the 4 confirmed P1 bugs + `close_contours` + targeted regression tests, and capture a frozen Release performance/latency baseline before touching `0.3.0` core contracts. (Do NOT block `0.2.1` on unrelated `octara-core` module restructuring; evaluate intra-crate layer check & minimal feature hygiene only if zero-risk.)

### 0.1 Exact File-Level Changes

1. **P1 #1 — Wayland Cold-Glyph Wake Loss & `feedback_pending` Decoupling**
   - [hosts/octara-host-native/src/window/outlines.rs](/Users/devxiyang/code/octoii-works/octara/hosts/octara-host-native/src/window/outlines.rs):
     - Pass a `HostWake` (or window-scoped `PlatformSender` callback carrying `(WindowId, device_gen, request_seq)`) into `OutlinePreparation::prepare`.
     - When the background utility worker sends its `GlyphBatch`, immediately invoke the wake callback so the event loop wakes and schedules a redraw even after the originating `FrameClockTick` has ended.
     - Keep retry ownership if `WorkerPool::native().try_submit(...)` returns `Err(job)` (queue full).
   - [hosts/octara-host-native/src/os/linux/wayland/presentation.rs](/Users/devxiyang/code/octoii-works/octara/hosts/octara-host-native/src/os/linux/wayland/presentation.rs):
     - Decouple `feedback_pending` (`wp_presentation_feedback`) from `Clock::pending()` / `try_acquire_drawable`: track presentation feedback per `FrameStamp` (small bounded queue/map) for scanout telemetry & underlay resume, while `wl_callback` (`frame_pending`) governs compositor frame pacing.
     - Ensure `end_frame_tick()` checks a `redraw_requested_during_tick` flag so a `request_redraw()` issued during an active tick (e.g. cold outline return) re-arms a fresh tick instead of being silently swallowed by `queued_tick == true`.
   - **Regression Test**: Add a fake-clock unit test in `hosts/octara-host-native` where the outline worker finishes *after* `end_frame_tick()` with zero subsequent mouse/timer/scanout events, asserting the window still wakes and submits the frame containing the newly prepared glyphs; plus a Wayland presentation test verifying delayed/discarded `wp_presentation_feedback` does not stall the next `wl_callback` tick.

2. **P1 #2 — Vulkan Font-Table Replacement Invalidation**
   - [render/octara-render/src/pages.rs](/Users/devxiyang/code/octoii-works/octara/render/octara-render/src/pages.rs):
     - Add explicit `font_revision` tracking on `GpuScene` (incremented via `mark_fonts_changed()` / controlled helper and checked via `font_revision()` — or hash/fingerprint of `scene.fonts` in `GpuScene` if `scene.fonts` remains public in `0.2.1` so direct `scene.fonts[i] = ...; scene.mark_descriptors_changed();` STILL invalidates reliably!).
     - **Important for `0.2.1` compatibility**: Because `scene.fonts` is `pub Vec<SceneFontInstance>` in `0.2.x`, compute/compare `source_fonts` (or font identity vector) in BOTH Vulkan `GlyphState` AND `OutlinePreparation` (just like Metal `scene.rs:118`), rather than relying solely on callers remembering a new method!
   - [render/octara-render-vulkan/src/glyphs.rs](/Users/devxiyang/code/octoii-works/octara/render/octara-render-vulkan/src/glyphs.rs):
     - Track `source_fonts: Vec<SceneFontInstance>` (or font fingerprint) in `GlyphState`; treat `fonts_changed` as invalidating `unchanged()` and clearing `self.revisions` so unchanged pages re-bind to the new font outlines.
   - [hosts/octara-host-native/src/window/outlines.rs](/Users/devxiyang/code/octoii-works/octara/hosts/octara-host-native/src/window/outlines.rs):
     - Include a font-table fingerprint/revision in `RequestKey` so replacing `scene.fonts[i]` invalidates `self.ready`.
   - **Regression Test**: Add a Vulkan `lavapipe` parity test reusing the same window, same page, and same `glyph_id`, replacing `scene.fonts[0]` with a visually distinct font face + `mark_descriptors_changed()`, asserting incremental render matches a cold rebuild pixel-for-pixel.

3. **P1 #3 — Metal Static Page Stale `chunk_id`**
   - [render/octara-render/src/abi.rs](/Users/devxiyang/code/octoii-works/octara/render/octara-render/src/abi.rs):
     - Verify `SceneRoot` has `chunk_bounds_count: u32` (or add it using existing padding/regen via `build.rs`).
   - [render/octara-render-metal/src/scene.rs](/Users/devxiyang/code/octoii-works/octara/render/octara-render-metal/src/scene.rs) & [render/octara-render-metal/src/shaders/stage2_cull_icb.metal](/Users/devxiyang/code/octoii-works/octara/render/octara-render-metal/src/shaders/stage2_cull_icb.metal):
     - Publish `root.chunk_count = scene.chunk_bounds.len() as u32` into `SceneRoot`.
     - Stop mutating/baking `descriptor.chunk_id = u32::MAX` at page upload time; instead bounds-check `page.chunk_id >= root.chunk_count` directly in `page_visible()` (line 137) on GPU! (Verify Vulkan `cull.comp` does the exact same bounds check.)
   - **Regression Test**: Add a Metal 4/3 parity test keeping a static page untouched while cycling `chunk_bounds`: valid off-screen chunk → empty `chunk_bounds` (page MUST become visible!) → restored on-screen/off-screen chunk, asserting exact visible pixels at every step.

4. **P1 #4 — Vulkan Scrollbar Axis Bitmask & `Always` Idle Spin**
   - [render/octara-render/src/abi.rs](/Users/devxiyang/code/octoii-works/octara/render/octara-render/src/abi.rs) & [render/octara-pipeline/src/gpu_emit/spatial.rs](/Users/devxiyang/code/octoii-works/octara/render/octara-pipeline/src/gpu_emit/spatial.rs):
     - Use `ScrollbarDesc`'s existing 16B trailing padding (keeping exact 64B stride!) to store clean unpacked fields: `axis: u32` (`0` = vertical, `1` = horizontal), `flags: u32` (`SCROLLBAR_ENGAGED`, `SCROLLBAR_ALWAYS_VISIBLE`), keeping `axis` strictly `0` or `1`.
   - [render/octara-render-metal/src/shaders/stage1_motion_spatial.metal](/Users/devxiyang/code/octoii-works/octara/render/octara-render-metal/src/shaders/stage1_motion_spatial.metal) & [render/octara-render-vulkan/src/shaders/stages.comp](/Users/devxiyang/code/octoii-works/octara/render/octara-render-vulkan/src/shaders/stages.comp):
     - Decode `bar.axis == SCROLLBAR_VERTICAL` cleanly on both backends.
     - Explicitly separate **visible** (`always_visible || engaged || fade > 0`) from **animating** (`!always_visible && !engaged && fade > 0 && fade < 1`, or still within fade-out timer) so `Always` mode renders at full alpha with **`any_track_active == 0`** when idle!
   - **Regression Test**: Table-driven tests on BOTH Metal and Vulkan covering `(Vertical | Horizontal) × (Idle | Hover/Engaged | Drag | Always)`, asserting BOTH thumb rect coordinates AND `feedback.any_track_active`!

5. **Curve Closing Fix (`close_contours`)**
   - [render/octara-render/src/curves.rs](/Users/devxiyang/code/octoii-works/octara/render/octara-render/src/curves.rs) (line 286):
     - In `close_contours`, set `open = true` not only on `MoveTo`, but also on `LineTo`, `QuadTo`, and `CurveTo` (handling paths like `M ... Z L ... L ...` that rely on implicit closing at contour end).
   - **Regression Test**: Unit test in `render/octara-render/tests/curves.rs` comparing `M ... Z L ... L ...` against explicit `M ... Z L ... L ... Z` for both `NonZero` and `EvenOdd`.

6. **Freeze `0.2.1` Release Baseline**
   - Record baseline metrics (Release build on Apple Silicon macOS + Vulkan `lavapipe` where applicable) in a reproducible benchmark command/log for:
     - 1k / 6k / 60k visible primitives
     - 100k logical virtual list fast scroll (preserving existing `hot_frame.rs` P99/P99.9 measurement harness)
     - Single giant paragraph resize
     - Cold CJK text burst
     - Dual-window 60/120 Hz, 2 interleaved backdrop blurs, HDR video
     - Real macOS ARM64 Release interactive scroll P50/P95/P99/P99.9 CPU prepare, GPU time, upload bytes, missed display targets, input→present→scanout latency.

7. **Ship `0.2.1`**
   - Bump workspace version to `0.2.1`, regenerate `tooling/octara-cli/skill/api.json.gz`, run full gate suite (Metal + Vulkan `lavapipe` + CLI + iOS + Wasm + `cargo publish --workspace --dry-run --locked`), commit & tag `0.2.1`, push `upstream main 0.2.1` & `origin main 0.2.1`, publish all 15/15 crates in one shot, and notify downstream thread `b6523c3f-1695-4079-aba2-6ed13c198dd0`.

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

## Phase 4 — Post-`0.3.0`: Native Windows Host (`Win32 + Vulkan 1.3`)

- Replace the current placeholder `hosts/octara-host-native/src/os/windows/mod.rs` stub with a real native Win32 host (HWND lifecycle, per-monitor DPI, Win32 IME, UIA AccessKit, input timestamps, device loss/recovery) backed by `octara-render-vulkan` (1.3 profile).
- Run an early **DXGI / DirectComposition interop prototype gate** testing transparent windows, hybrid integrated/discrete GPUs, HDR/SDR switching, video sharing, and child views.
- Keep native **Direct3D 12** strictly as a data-triggered follow-up if and only if Vulkan interop on target Windows hardware repeatedly requires cross-adapter copies or misses latency/coverage gates.
