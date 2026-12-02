# Octara Roadmap

## Released Milestones

### `0.1.0` – `0.1.5` — Core Runtime, Direct GPU Renderers & Modular Platform Ecosystem
- Layered v2 architecture enforced by `tools/check_layers.py` (`core/*`, `render/*`, `ui/*`, `hosts/*`, `modules/*`, `tooling/*`).
- Direct Metal renderer (`octara-render-metal`) and Vulkan/wgpu path (`octara-render-vulkan`, `octara-gpu`) with compile-time WGSL shader validation (`octara-shader-compiler`, `octara-shader-macros`).
- Reactive runtime, keyed list derivation, `#[ui]` static subtree hoisting, `octara-headless` + `octara-kit`, streaming `octara-markdown` (`math` + `composer`), and 14 optional `octara::module` packages.
- Full `octara` CLI toolchain (`vocab`, `explain`, `check`, `audit`, `inspect`, `launch`, `run`, `dev`, `bundle`, `modules merge`, `replay`, `web`, `release`, `skill`).

### `0.1.6` – `0.1.15` — Single-Track Pipeline, Low-Latency Apple Presentation, Phosphor Icons & Autonomous GPU-Driven Engine
- **Unified Retained Pipeline & Zero-Alloc Worker (`0.1.6`–`0.1.7`)**: Eliminated legacy display-list abstractions in favor of a single-track `FrameScene` planner and unified `FrameGraph`, reaching **0 Rust allocator calls/frame** end-to-end across Host and Metal worker.
- **Unified Apple `CADisplayLink` + Direct Metal Presentation (`0.1.8`–`0.1.9`)**: Unified macOS and iOS onto pure `CADisplayLink` + `CAMetalLayer::nextDrawable()` with `framebufferOnly = true` (direct scanout), 3-drawable non-blocking swapchain pacing, and immediate `DrawTrigger::Wake` on discrete updates.
- **Phosphor Icons, Kit Slots & Built-In Theme Polish (`0.1.10`)**: Replaced Lucide with MIT-licensed **Phosphor Icons** (`@phosphor-icons/core@2.1.1`, 1,512 icons in `Regular` and `Fill`), added `IconButton::icon_size`, `Switch` / `EmptyState` / `CommandPalette` style slots & shortcuts, intrinsic-width `Segmented`, sans-serif `Kbd`, WCAG AA 4.5:1 built-in Light/Dark theme refinements, and a CLI-first `octara` agent skill.
- **macOS Synchronous Live Resize & Transparent Color Motion (`0.1.11`)**: Fixed flipped `CAMetalLayer` top-left anchoring (`kCAGravityBottomLeft` + `masksToBounds` + exact `viewport` convergence on `windowDidEndLiveResize:`), added synchronous transactional layout & Metal present during macOS live resize (`GpuTask::wait_ready`), fixed `ColorTrack` alpha-only interpolation for `Color::TRANSPARENT`, and made `IconButton` tooltips opt-in (decoupled from accessible `.label(...)`).
- **120 Hz Long-List Scrolling & Metal Rendering Upgrades (`0.1.12`)**: Added single-leaf & glyph-run `opacity` folding without offscreen render targets, widened `RetainedSpan` clip-chain caching (`4 → 8`) + `RenderWork` per-chunk reuse counters (`scheduled_chunks_reused` / `scheduled_chunks_built`), `SceneEncoder` PSO/atlas/sampler state deduplication and 25% shadow-cut thresholding, Retina 2-phase glyph quantization + `GlyphCache::prewarm_ascii`, and zero-alloc `FrameProgress` `presented_at_ns` reporting from `MTLDrawable::presentedTime()` with monotonic fallback.
- **Extreme 2-Layer GPU-Driven Engine, Metal 4, Vulkan 1.3/1.4 & Direct WebGPU (`0.1.13`)**: Replaced the retained CPU planner and middleman `octara-gpu` crate with a unified `#[repr(C)]` paged `GpuScene` ABI (`48 KB` tiered `1:2` UMA segments, 64-primitive pages, Bindless textures, `NativeCutout` punch-through, `Memoryless Depth16` Early-Z/HSR), autonomous GPU motion/spatial/word-wrap/culling/indirect execution, GPU self-rasterized `R8Unorm` Glyph Atlas + Slug quadratic Bezier curves, Apple Silicon `[[color(0)]]`/`imageblock` Tile Shader optical effects, automatic Metal 4 submission (`MTL4CommandQueue`/`MTL4CommandAllocator`) with bit-identical Metal 3.2 baseline parity, Vulkan 1.3 Modern Profile (+ Vulkan 1.4 local read & `VK_EXT_device_generated_commands`), direct `web-sys` WebGPU (removing `wgpu`, `swash`, and `zeno` and unifying on `skrifa 0.49.0`), `Taffy 0.16.1` with first-class `Length::Calc` across Native & Web, and hot/cold SoA control-plane fast paths (`0.343 ms` GPU scroll P50, `0.011 ms` 20k-prim CPU encode P50, zero steady-state allocations on warm scroll).
- **Clock-Aligned Scanout Telemetry & 4-Frame Presentation History Ring (`0.1.14`)**: Decoupled `FrameProgress` scanout settlement/cancellation state from `presented_at_ns`, added `GPUEndTime()` / Apple `CLOCK_UPTIME_RAW` completion fallback upgraded seamlessly by hardware `MTLDrawable::presentedTime()` / Wayland `wp_presentation`, and added a zero-allocation 4-frame presentation history ring on `HostWindow` exposing `ShellFrames::last_scanout(window)` for authentic 120 Hz hardware VSync cadence measurement.
- **Unified Straight-Alpha Readback & Single-Source-of-Truth Text Layout (`0.1.15`)**: Consolidated linear-light premultiplied-sRGB to straight-alpha conversion in `octara_render::pixels` across Metal and Vulkan capture readbacks (eliminating translucent glass and rounded-corner PNG resampling artifacts), enforced CPU Taffy + Parley layout as the single source of truth for authored paragraphs (`PARAGRAPH_REFLOW` reserved for explicit GPU-owned reflow), and fixed local `max_width_px` / edge-width clamping in Metal and Vulkan Stage 1.5 word-wrap shaders.

---

## Upcoming

### `0.2.0` — Tier-2 Platform Expansion: Windows, Android & High-Performance TUI
- **Windows**: DirectX 12 GPU backend, native titlebar Mica/Acrylic material, IME candidate positioning, multimodal clipboard, WebView2 & native Windows module backends, `.msi`/`.exe` bundling in `octara-cli`.
- **Android**: `HostSurfaceKind::Android`, `android-activity` / `SurfaceView` / JNI host bridge, TalkBack accessibility, Android module backends, `.apk`/`.aab` bundling in `octara-cli`.
- **Terminal (`octara-host-tui`)**: Additive 120 Hz terminal host built on the decoupled layout kernel with SIMD cell diffing, DEC Mode 2026 synchronized output, Kitty Keyboard Protocol, and `AltScreen` / `InlineScrollback` modes.

---

## Platform Verification Matrix

Platform verification currently prioritizes **macOS 15.4+**, **iOS 18.4+**, **Web (Wasm / DOM / WebGPU)**, and **Linux (Wayland / X11)**.

| Area | Verification Entry Point |
| --- | --- |
| Editing, reordering, modals, and touch scrolling | [Headless regression tests](../tooling/octara-inspect/tests/headless.rs) |
| Multiple windows, virtual clock, and replay | [Deterministic simulation](../tooling/octara-inspect/src/dst.rs) |
| GPU queues, color, and readback | [Metal tests](../render/octara-render-metal/tests/) · [Vulkan tests](../render/octara-render-vulkan/tests/) |
| First frame in a native macOS window | [Native host smoke example](../hosts/octara-host-native/examples/smoke.rs) |
| Live DOM, selection, and rollback in Chromium | [Browser examples](../hosts/octara-host-web/examples/) |

## Release Quality Gates

Every release satisfies:
1. `python3 tools/check_layers.py` and `python3 tools/check_profiles.py` pass with zero boundary violations.
2. `cargo clippy --workspace --all-targets -- -D warnings` passes cleanly.
3. Cross-target checks pass for `wasm32-unknown-unknown` (default & `--features webgpu`) and `aarch64-apple-ios-sim`.
4. `cargo test --workspace --locked`, `cargo test -p octara-cli --doc --locked`, and `cargo publish --workspace --dry-run --locked` pass with zero failures.
