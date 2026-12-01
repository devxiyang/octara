# Octara Master Roadmap (`0.0.8` → `0.1.0` → `0.2.0`)

> **Mission**: Build a complete, zero-fork, pure-Rust cross-platform UI and application framework combining fine-grained compile-time-safe Signals, a sparse ECS micro-kernel, native GPU/DOM fidelity, deterministic simulation testing (DST), and an extensible `octara::module` ecosystem.
>
> **Core Principle**: Keep core crates (`octara-model` → `octara-host-*`) minimal, fast to compile, and strictly layered. Platform-specific capabilities and OS integrations live in optional, explicitly registered `modules/*` crates with mandatory pure-Rust Headless `mock()` backends.

---

## 1. Target Platform Priority & Minimum OS Baseline

| Priority Tier | Platforms | Minimum OS / Runtime Baseline | Strategy |
| --- | --- | --- | --- |
| **Tier 1 (Primary)** | **macOS**, **iOS**, **Web (Wasm/DOM + opt-in WebGPU)**, **Linux (Wayland/X11)** + **WebView** (`WKWebView`, `WebKitGTK`, Web `<iframe>`) | **macOS 15.4+ (Apple Silicon `Apple7+` / M1+)**, **iOS 18.4+ (A14+ / `Apple7+`)**, evergreen browsers (ES2022 + Wasm + WebGPU), modern Linux (**Vulkan 1.3** + Wayland/X11 + XDG Portal) | First-class feature parity, native ergonomics, accessibility, packaging, and CI gates through `0.1.0`. Zero pre-15.4/18.4, zero Intel Mac discrete GPU, zero OpenGL/GLES/WebGL, and zero Vulkan 1.0/1.1 legacy fallbacks. |
| **Tier 2 (Deferred)** | **Windows** (`DX12 SM 6.6`, `WebView2`, Win32/Mica), **Android** (`Vulkan 1.3`, `android-activity`, JNI, TalkBack) | **Windows 11 (DX12 FL 12_1 / SM 6.6)**, **Android 13+ (API 33+ / Vulkan 1.3)** | Architectural seams (`RawNativeSurface::Win32`, `HostSurfaceKind::Windows`, reserved `Android` variant) kept clean with zero core lock-in; full production backends land in `0.2.0` on the same bindless hardware floor. |

> **Zero-Legacy Hardware & OS Floor**: `octara-cli` defaults `LSMinimumSystemVersion = 15.4` (Apple Silicon `arm64`) and `MinimumOSVersion = 18.4`. All native GPU backends target a unified modern bindless floor (**Apple Silicon Metal 3.2+**, **Linux/Android Vulkan 1.3**, **Windows 11 DX12 SM 6.6**) — unconditionally relying on UMA/TBDR (`MTLStorageModeMemoryless`, Tile Shaders, `MTLResidencySet`), `VK_KHR_dynamic_rendering` + `VK_KHR_synchronization2` + BDA/descriptor indexing, `ResourceDescriptorHeap`, and modern Apple OS APIs (`CADisplayLink`, `WKWebsiteDataStore::dataStoreForIdentifier:`, `SMAppService`, `PHPickerViewController`, `UIWindowScene`, `NWPathMonitor`) with zero legacy compatibility shims.

---

## 2. Eight Production Framework Pillars

| # | Pillar | Core vs. Module Boundary | Target Milestone |
| --- | --- | --- | --- |
| **1** | **Four-Platform Core Interaction & Forms** (unified gestures, Pull-to-Refresh, soft-keyboard & OTP traits, scroll-dismiss keyboard, Drag Out, `WindowLevel`/`NSPanel`, Linux Wayland IME/HiDPI/Portal) | Core (`octara-model` / `tree` / `runtime` / `host-*`) | `0.0.9`–`0.0.10` |
| **2** | **Full Accessibility & Internationalization** (macOS/Linux AccessKit, Web ARIA Focus Trap/`inert`, **iOS `UIAccessibility` VoiceOver**, BiDi/RTL layout, Dynamic Type `text_scale`, `locale`, `high_contrast`) | Core (`octara-model` / `tree` / `pipeline` / `host-*`) | `0.0.9`–`0.0.10` |
| **3** | **Airspace & WebView Completeness** (`AirspacePolicy::SnapshotOnOcclude`, `WKWebsiteDataStore`, `WKUserScript`, download policy, Linux `WebKitGTK`) | Airspace in core and WebView in `modules/octara-webview` | `0.0.10`–`0.0.14` |
| **4** | **High-Frequency Platform Modules** (`notifications`, `secure-store`, `desktop-shell`, `storage`, `share`, `network`) | Optional `modules/*` (SPI-7) | `0.0.15` |
| **5** | **Production Complex Components** (`DataTable`, `TreeView`, `SplitPane`, gesture `BottomSheet`/`Drawer`, `Toast` stack, `DatePicker`/`ColorPicker`, `CommandPalette`, `Form Validation`) | `octara-headless` + `octara-kit` | `0.0.14` |
| **6** | **Modern Graphics, Motion & Export** (GPU `backdrop-filter` blur, spring physics & FLIP layout transitions, 120Hz frame pacing telemetry, vector PDF/print export from `FrameScene`) | `octara-pipeline` + `octara-render` + `octara-gpu` | `0.0.12`–`0.0.14` |
| **7** | **Advanced Hardware Modules** (`biometrics`, `audio`, `camera`, `location`, declarative deep-link routing helpers) | Optional `modules/*` (SPI-7) | `0.0.14` |
| **8** | **Engineering DX, Packaging & DevTools** (`octara dev` state-preserving fast restart via `RestartState`, `octara bundle` for macOS/iOS/Web/Linux, visual DevTools HUD over `octara-inspect`, API freeze) | `octara-cli` + `octara-inspect` | `0.1.0` |

---

## 3. Milestone Plan

### `0.0.8` — Cycle Naming Cleanup, `octara::module` Spine & Initial Official Modules *(Released)*
- **Spec**: [14 — Cycle Terminology Cleanup & `octara::module` Platform Extension Architecture](v2/14-octara-module-architecture.md)
- The runtime adopted Cycle terminology with `AppError` and `CycleReceipt`. The `octara::module` SPI added typed calls, scope cancellation, lifecycle events, native view registration, and headless mocks.
- WebView, video, file picking, and haptics moved into optional first-party modules. `octara modules merge` collects platform metadata declared in each module’s `octara-module.toml`.

---

### `0.0.9` — Core Gestures, Soft-Keyboard Traits, RTL & P0 120Hz CPU+GPU Rendering Overhaul *(Released — `f0e572c`)*
- **Spec**: [15 — Tier-1 Core Interaction, Accessibility, Forms, RTL & Airspace Closure](v2/15-four-platform-core-polish.md) (Wave A + Wave B1 / C7)
- **Delivered**:
  - Unified gestures (`GestureEvent::{Pinch, Rotate, LongPress, DoubleTap}`, `PullToRefresh`, `ScrollDismissesKeyboard`), `InputTraits` (`KeyboardType`, `ReturnKeyType`, `TextContentType`), BiDi/RTL `Direction` & `SystemPreferences::{locale, text_scale, high_contrast}`.
  - End-to-end CPU+GPU Scroll-Space Separation (`SpatialTable`, retained GPU instance buffers, 5K `DamageRect` partial rasterization, dormant `AccessKitProjector`, O(1) bulk retirement), unified Apple `CADisplayLink`, monotonic presentation, and causal VSync input coalescing.

---

### `0.0.10` — Direct Native Hosts, ECS Layout Kernel, Unified Native IME & Smaller Core Dependencies *(Released)*
- **Specs**: [15 — Tier-1 Core Closure](v2/15-four-platform-core-polish.md) (C3–C6), [17 — Direct Native Platform Hosts (Zero `winit` Architecture)](v2/17-native-platform-hosts-without-winit.md), [18 — Native ECS Layout & Spatial Kernel (Zero-`TaffyTree` Architecture)](v2/18-native-layout-and-spatial-kernel.md), [19 — Unified Native IME, Text Editing & Clipboard Hygiene](v2/19-unified-native-ime-and-text-editing.md) & [20 — Zero-Bloat Core Dependencies & Native OS Primitives](v2/20-zero-bloat-core-dependencies.md)
- The native shell uses `OsHost`, `OsWindow`, and `PlatformEvent` with direct AppKit, UIKit, Wayland and X11 backends. iOS adds VoiceOver, `StatusBarStyle`, and scene-local keyboard layout. The Web host adds visual viewport handling, page metadata, close confirmation, and modal focus isolation.
- `El::on_drag_start` offers `DragItem` data to AppKit, Linux, or the browser. `WindowLevel` adjusts stacking on macOS and X11, and macOS supports non-activating panels. `AirspacePolicy::SnapshotOnOcclude` lets native view factories opt into snapshotting for covered overlay views.
- `LayoutKernel` runs Taffy’s flex and grid algorithms over ECS nodes. It isolates relayout boundaries, tracks local geometry separately from viewport position, and updates the spatial index on demand. `Contain` also maps to CSS on the Web. Dense rollback journals preserve committed projection state when a cycle fails.
- Native hosts share `HostTextBridge` for IME composition and session reconciliation. The runtime routes `EditorCommand` through a common editing path, and `ServiceRequest::WriteClipboard` offers text, images, or files through platform clipboard APIs where supported.
- Apple hosts use `NSURLSession` and ImageIO for image loading. Native media workers accept an app-provided `MediaTransport` for HTTP images, and Linux uses its window protocols for clipboard transfers. The host dropped its Tokio and Reqwest dependencies, `octara-tree` now uses a compact BCP-47 direction table, and the renderer owns its blocking helper.

---

### `0.0.11` — Direct Apple Metal Renderer (`octara-render-metal`), Ultra-Low-Latency Presentation & 2.5D / Zero-Copy 3D Compositor *(Released)*

- The original design and target metrics are in [Specification 21](v2/21-direct-metal-renderer-and-25d-compositor.md).
- **Wave E1** split device-free `plan` from optional `wgpu` encoding in `octara-render`. The native host shares device and surface lifecycle code through `octara-gpu::GpuBackend`. `WindowRuntime::can_coalesce_wheel()` lets eligible same-direction wheel events share a hit test between display ticks. AppKit uses Core Video for interactive display ticks and rebinds the clock when the window changes screens. [Display clock hardware results](../../tools/macos-display-clock/README.md)
- **Wave E2** made `octara-render-metal` the default renderer on macOS and iOS, with zero `wgpu` or `naga` dependencies in default Apple host builds. Linux used `wgpu` at that stage. Metal uses native MSL pipelines, retains a backing texture for partial redraws, and schedules non-transactional presentation on the rendering command buffer. Metal frame traces report CPU and GPU stages and the actual presentation time.
- **Wave E3** added `Transform3D` with `Mat4` in `SpatialTable` and CSS `matrix3d` on the Web. Use `ImageSource::External` for zero-copy compositing of Metal textures, IOSurfaces, supported Core Video pixel buffers, `wgpu` textures, or a browser `<canvas>`.
- **Wave E4** made AppKit live resize progressive in `d8b0d87`. The host applies the latest pending size after display acknowledgement of the submitted frame. It retains transactional presentation and top-left alignment and updates drawable size without draining the GPU queue. In two approximately two-second drag trials on a 60 Hz Dell S2725QS, each trial presented 39 distinct, strictly increasing sizes. All 41 drawables acquired during each drag were submitted and reported positive, strictly increasing `presentedTime` values. The measured presentation cadence was 21.36 Hz in both trials. The maximum gap during the drag and the gap spanning mouse-up were both 50 ms. The first frame at the final size appeared 65.3–65.6 ms after AppKit ended live resize. The release coordinator accepted these results for `0.0.11`. The original 60 Hz live-resize cadence and sub-50 ms final-size recovery targets remain open.

---

### `0.0.12` — Unified Scroll Architecture, Analytic Compositor Tracks & 2D Native Virtual Viewport *(Released)*
- **Spec**: [22 — Unified Scroll Architecture, Analytic Compositor Tracks & 2D Native Virtual Viewport](v2/22-scroll-architecture-and-virtual-viewport.md)
- **Scope (Tier-1 Platforms: macOS, iOS, Web, Linux + DST)**:
  1. **Wave S1 — Unified `ScrollEngine`, Continuous Input Coalescing & `PaintScene` Analytic `ScrollTrack`**:
     - Single authoritative `ScrollEngine` + pluggable `ScrollPhysics` (`ScrollPolicy` / 2D `ScrollSlot`), Scroll Session Latching (`Direct` → `Momentum`), Apple nonlinear rubber-band overscroll, touch/pointer `VelocityTracker` + `0.998/ms` fling deceleration, discrete wheel smooth glide, and progress-locked scrollbar thumb dragging.
     - Unify drag `PointerMove` into `FrameInput` coalescing + cold-start lead frame; add thresholded `ScrollWindowSubscription` deadbands; sample active `ScrollTrack`s analytically inside `PaintScene` at `DisplayPulse.target` under the `Valid Horizon` contract (0 Reactive/Layout work, GPU `SpatialTable` overscroll, zero `16 ms` / `60 Hz` hardcoding).
  2. **Wave S2 — 2D-Ready Native `VirtualSlots` & `VirtualList v2`**:
     - Replace Flex spacer virtual lists completely with sparse ECS `VirtualExtent(Size)` + `SlotOrigin(Point)` isolated slot layout (`Contain::LAYOUT | Contain::PAINT`) on native and `translate3d + contain` on Web; single-pass exact anchor reconciliation.
     - Four decoupled `VirtualList v2` modules: `ExtentIndex` (`estimate_height` + `Copy` `ExtentCache`), `ViewportPlanner` (velocity-aware asymmetric pixel bands + deadband), `ResidencyPool` (3-state `Active/Parked/Evicted` LRU), and `MountScheduler` (deterministic frame-budgeted mounting + velocity-gated placeholder).
  3. **Wave S3 — Reactive `ReadList::flat_map`, `DocumentCache` & Background Text Pre-Shaping**:
     - Incremental `flatten.rs` outer-to-inner block projection in `octara-runtime::graph::list` (preserving cross-block `SmartCopy` via `LogicalGroupKey`).
     - Thread-safe `octara-markdown::DocumentCache` (parsed AST + syntax-highlighted spans decoupled from row `Scope`) plus modularized `octara-pipeline::text` (`Arc<FontRegistry>` with shared `SourceCache` + `Send + Sync` `ShapeCache`) wired to `PrefetchHint` QoS background pre-warming.
  4. **Wave S4 — Core Engine Hygiene, Atlas Deduplication & Unified `FrameTelemetry`**:
     - Lift device-free `AtlasAllocator`, pass planning, sample resolution, redraw decisions, and transition history into `octara-render::plan` (shared across Metal and `wgpu`).
     - Decompose monolithic `cycle.rs`, `editor.rs`, and `el.rs`; store view mount state in scope-owned generational arenas (`0 Rc`, `0 RefCell`); tighten `octara-host-native` FFI wrappers; expose unified four-platform [FrameTelemetry history](v2/06-inspect-dst-release-migration.md#12-frame-telemetry).
  5. **Wave S5 — Whole-Project Zero-Legacy Purge**:
     - Remove the dead untyped JSON `NativeView` / `WindowNativeViews` / `NativeCommand` / `NativeEvent` dual-track across 10 core crates in favor of the sole typed `TypedNativeProps` / `NativeViewFactory` channel; remove pre-scene iOS `launch_legacy()` fallback (defaulting CLI iOS plists to `UIApplicationSceneManifest`); compact `NodeFlags` to contiguous bits `0..=21`.

---

### `0.0.13` — 120 Hz Hardware-Ceiling Renderer, Unified Compositor & 4-Tier Author Custom Rendering *(Released)*
- **Specs**: [23 — Incremental `PaintChunk` Renderer, 120 Hz Native Hardware Ceilings & Direct GPU Backends](v2/23-incremental-chunk-renderer-and-native-gpu-backends.md) (Waves R1–R3), [24 — Core Path Unification, Compositor Convergence & 4-Tier Author Custom Rendering](v2/24-unified-compositor-and-author-custom-rendering.md), [25 — CPU Parallel Layout/Text Ceilings, 60/120 Hz Live Resize & Analytic GPU Compositor Motion](v2/25-cpu-layout-text-ceilings-and-gpu-compositor-motion.md), and [Refactoring & Execution Plan](v2/refactoring-plan-0.0.13-0.1.0.md)
- **Scope**:
  1. **Phase 0 (Zero-`Rc` Core Hygiene & Multi-Window Isolation)**: Eliminate all residual `Rc`/`RefCell` in `octara-pipeline`; split `MetalRenderer` into process-shared `MetalDeviceResources` + per-window `MetalWindowState`; decompose oversized `layout/mod.rs`, `paint/mod.rs`, and `paint/scene.rs`.
  2. **Phase 1 / Wave R1 (Apple Silicon Metal 3.2+ Ceiling)**: Triple-buffered persistent `FrameRing` (0 per-frame `MTLBuffer` allocations), `framebufferOnly = true` AFBC direct-to-drawable fast path + `maximumDrawableCount = 3` / `2-in-flight` `MTLSharedEvent`, `MTLBinaryArchive` PSO cache, `MTLResidencySet`, and locked Apple Silicon `Apple7+` floor.
  3. **Phase 2 / Wave R2 (Incremental `PaintChunk`, `AtlasHandle`, Parallel Layout & 60/120 Hz Live Resize)**: Universal `PaintChunk` + `ChunkHeader` + `ChunkPlanCache` + viewport culling, generational `AtlasHandle(slot, epoch)`, deletion of `Part::ScrollFrame` dual-track & `supports_damage` cliff, visible-viewport-first Live Resize & multi-core `Contain::LAYOUT` parallel layout/shaping.
  4. **Phase 3 / Wave R3 (128B `CompositorSlot`, Liquid Glass & Large-Document `LineBlock`)**: Unified 128-byte cache-aligned GPU `CompositorSlot` (Spring / `FlipMode::{Clip, Scale}` / cached group-opacity layer / GPU `TextRevealTrack` / inverse `transform⁻¹` hit-testing + DOM Web parity), exact power-of-2 GPU instance packing (`GlyphInst 32B`, `ShadowInst 32B`, `ImageInst`/`GradientInst 64B`), `feature_mask` fast paths & `SMALL_GRID_THRESHOLD = 32` ([Spec 28](v2/28-hardware-native-kernel-and-algorithmic-ceilings.md)), Apple Silicon TBDR 0-radius Tile Shader + `r > 0` Dual-Kawase Liquid Glass + opt-in Display P3/EDR, and 64-line `LineBlock` + ASCII monospace + `SegmentWidths` SoA fast paths.
  5. **Phase 4 / Wave R4 (4-Tier Author Custom Rendering & Legacy Purge)**: Optional `octara-shader-macros` (target-aware AOT WGSL → MSL/SPIR-V/HLSL/WGSL, `0 naga` in `octara-macros`), `ShaderMaterial`/`BackdropEffect`, `CustomPass` + native Metal escape hatch, `MTLSharedEvent`-fenced `ExternalTextureHandle`, and deletion of `&wgpu::Device` `custom::*` and `Material::native_msl`.

---

### `0.0.14` — Layer-0 `octara-kernel`, App Runtime Spine & Direct Linux Vulkan 1.3 (`octara-render-vulkan`) *(Released)*
- **Specs**: [28 — Hardware-Native Kernel Primitives & Algorithmic Ceilings](v2/28-hardware-native-kernel-and-algorithmic-ceilings.md), [27 — App Runtime Spine: Memory Pressure, QoS Workers, Async Resources & Navigation](v2/27-app-runtime-spine-memory-qos-async-and-navigation.md), and [23 — Native GPU Backends](v2/23-incremental-chunk-renderer-and-native-gpu-backends.md) (Wave R4)
- **Scope (3 Waves: K1 → K2 → K3, zero backwards compatibility)**:
  1. **Wave K1 — Layer-0 `core/octara-kernel` & Hot-Path Power-of-2 Replacements**: Extract zero-dep `no_std + alloc` Oracle-verified hardware primitives (`BitTree64` replacing `DirtyBitmap` `FxHashMap`, `B32PrefixTree` replacing `Seq<K>` binary Treap, `FrameBump`, `ShadowRing128`, `BandAtlas`, `TileMask64` + 4-lane SIMD AABB + Morton Z-order grid, `lazy_drop`), `FrameRing` `FRAMES = 4` + 64 B DMA staging alignment, Persistent GPU Chunk Pool (`MTLHeap` / `ReBAR`), and CPU Discretized Scanline occlusion culling & minimal-area damage strips.
  2. **Wave K2 — App Runtime Spine**: Unified `MemoryPressure` + `CacheBudget` priority eviction, declarative `AssetHandle` pipeline, single QoS-tiered native worker pool (`UserInteractive`/`Utility`/`Background`, `align(128)`, DST inline mode) hosting `lazy_drop`, scope-bound `Resource<T, E>` & SDS-preallocated `StreamSignal<T>`, core `SystemEvent::OpenUrl` / single-instance D-Bus ingress, and optional declarative `Router<R>`.
  3. **Wave K3 — Direct Linux Vulkan 1.3 (`render/octara-render-vulkan`)**: Direct `ash` encoding with dynamic rendering, synchronization2, a four-slice timeline upload ring, buffer device addresses, AOT SPIR-V, and a persistent pipeline cache. Wayland and X11 share the backend. DMA-BUF synchronization, KHR present IDs and waits, and Google display timing depend on driver capabilities. Linux defaults to Vulkan with zero `wgpu` and `naga` dependencies.

---

### `0.0.15` — High-Frequency System Modules & WebView Depth *(Released)*
- **Spec**: [16 — High-Frequency System Modules & WebView Depth](v2/16-high-frequency-modules.md)
- **Scope (built directly atop `0.0.14` App Runtime Spine across macOS, iOS, Web, Linux + Headless `mock()`)**:
  1. **`modules/octara-notifications`**: Local notifications, permission state machine, remote push token registration, tap/action deep-link wake wired into `SystemEvent::OpenUrl` (`UNUserNotificationCenter`, Linux `org.freedesktop.Notifications` D-Bus, Web Notification API).
  2. **`modules/octara-secure-store`**: Encrypted credential/secret store with mandatory `SENSITIVE = true` redaction (Apple Keychain, Linux Secret Service D-Bus, Web Crypto AES-GCM + IndexedDB).
  3. **`modules/octara-desktop-shell`**: System tray (`NSStatusItem` / Linux StatusNotifierItem D-Bus) with reactive menus & click events, global hotkeys (macOS / Linux XDG GlobalShortcuts portal), and launch-at-login (`SMAppService` / Linux autostart `.desktop`).
  4. **`modules/octara-storage`**: Standard app directories (`AppData` / `Cache` / `Temp` / `Documents`) + atomic KV store (Native filesystem + Web IndexedDB/OPFS) + one-line `RestartState` persistence integration.
  5. **`modules/octara-share`**: Native share sheets (`UIActivityViewController`, `NSSharingServicePicker`, Linux portal/fallback, Web Share API).
  6. **`modules/octara-network`**: Reactive `ReadSignal<NetworkStatus>` + change events (`NWPathMonitor`, Linux NetworkManager/netlink, Web `navigator.onLine`).
  7. **`modules/octara-webview` Depth**: `WebViewProfile::{Persistent, Ephemeral}` (`WKWebsiteDataStore`), cookie/cache management, `WKUserScript` injection (`DocumentStart` / `DocumentEnd`), CSP policy helpers, and download interception (`WKDownloadDelegate`).

---

### `0.1.0` — Production Beta: Clean-Sheet UI/Style API, Unified Kernel Spine, DX Moat & Core API Freeze *(Released)*
- **Specs**: [30 — Clean-Sheet Style Kernel, UI Primitives, Headless & Kit Architecture](v2/30-clean-sheet-style-ui-headless-and-kit.md), [28 — Hardware-Native Kernel Primitives & Algorithmic Ceilings](v2/28-hardware-native-kernel-and-algorithmic-ceilings.md), and [26 — Engineering DX Moat](v2/26-engineering-dx-devtools-bundling-and-repro.md)
- **Merged Pre-`0.1.0` Foundation (landed on `dev`, skipping standalone `0.0.16` publish)**:
  - Complex community controls (`DataTable`, `TreeView`, `SplitPane`, `BottomSheet`/`Drawer`, `Toast`, `DatePicker`/`TimePicker`/`ColorPicker`, `CommandPalette`, `Form`), native OS print dialog hook, Linux `WebKitGTK` backend inside `modules/octara-webview`, and 4 hardware modules (`octara-audio`, `octara-biometrics`, `octara-camera`, `octara-location`, bringing official modules to 14).
- **Stage 1 — Clean-Sheet Workspace, Style Kernel, UI Primitives, Headless & Kit ([Spec 30](v2/30-clean-sheet-style-ui-headless-and-kit.md), Waves U0–U3)**:
  1. **Wave U0**: Reorganize workspace into 6 semantic domains (`core/`, `ui/`, `render/`, `hosts/`, `modules/`, `tooling/`), upgrade `tools/check_layers.py` with directory layering + 600-line file cap, and feature-decouple `octara-pipeline` (`layout` / `text` / `paint` / `a11y`).
  2. **Wave U1**: Enforce `size_of::<StyleProp>() <= 16`, split `LayoutStyleId`/`VisualStyleId`/`TextStyleId` interning pools, zero-heap `Theme` with `MaterialToken`/`MotionToken`/`Density`, replace the string utility parser with short typed `Styled` methods + 8-byte `&'static CompiledStyle` O(1) interning.
  3. **Wave U2**: Split `ElementProps` into `HotProps + Option<Box<RareProps>>`, decompose `view/list.rs`, reorganize `octara-headless` into 1:1 domain folders + shared `DismissableLayer`/`FocusScope`/`RovingFocus` + `Draggable`/`Sortable`+FLIP/`Swipeable`/`Resizable`.
  4. **Wave U3**: Reorganize `octara-kit` 1:1 with `octara-headless`, replace all positional-arg Kit functions with Fluent Builders (`Styled + IntoView`), eliminate hardcoded dimensions, wire default 120 Hz GPU `MotionToken` interactions, and add `Kbd`/`Card`/`EmptyState`/`ScrollArea` + `MaterialToken::GlassRegular` defaults.
- **Stage 2 — Unified Kernel Spine & Algorithmic Ceilings ([Spec 28](v2/28-hardware-native-kernel-and-algorithmic-ceilings.md), Wave K4)**:
  - Converge `EntitySlot(u32)` spine, `TopoSignalSlab`, `BlockFlatTree` (`B = 128`) + `StyleInternPool`, exact `32 B`/`64 B` `NodeCore`, Wasm SIMD128 `measure.rs` stride, `DrawKey(u64)` Radix compaction, `O(N)` Monotonic-Queue balanced line wrapping, `O(1)` Four-Russians LCA, and Myers/Bitap 100k fuzzy search — guarded by `0 alloc` & `p99.9` hardware CI gates.
- **Stage 3 — Engineering DX Moat & Core API Freeze ([Spec 26](v2/26-engineering-dx-devtools-bundling-and-repro.md), Waves D1–D2)**:
  - `octara dev` state-preserving fast restart, Layer-4 optional `octara-devtools` HUD (0 B in release), `octara bundle` one-command four-platform signing/packaging (merging all 14 `octara-module.toml` manifests), `.octara-repro` deterministic failure bundles, Tier-1 CI matrix, and `0.1.0` crates.io release + core public API freeze.

---

### `0.1.1` — Kernel Hardening, Compile-Time Privacy, Extension SPIs & `v1` Golden Vectors *(Released)*
- **Spec**: [31 — Extension SPI & `v1` Protocol Contracts](v2/31-extension-spi-and-v1-protocol-contracts.md)
- **Delivered**: `O(1)` hierarchical `TimingWheel` + `slack_ms` timer coalescing (4.98× faster churn), bounded `DeltaRing<T>` slow-consumer `Reset` backpressure (217× faster cursor reads), `BinaryFuse8` static filter (9.34 bits/key), hardware `prefetch_read`, compile-time `Redacted<T>` / `SensitiveCx` privacy across `secure-store`/`biometrics`/`location`, `octara` `preset-*` target profiles + CI size/symbol/dependency gates, frozen zero-fork public Extension SPIs (`CustomComputePass`/indirect draw, external text/extent sources, external `ThemePack`), and checked-in `v1` Golden Test Vectors for `.octara-repro` and `octara-inspect`.

---

### `0.1.2`–`0.1.4` — Declarative Render Graph, Compiler Static Hoisting, Virtual-Memory Arenas & Silicon Ceilings *(Released)*
- **Spec**: [32 — Declarative Render Graph, Compiler Static Hoisting, Virtual-Memory Arenas & Silicon Ceilings](v2/32-render-graph-compiler-and-silicon-ceilings.md)
- **`0.1.2` (Render Graph + Bindless + BBR Pacing)**: Shared SSA Render Graph (DCE + linear-scan transient VRAM aliasing + automatic barrier synthesis across Metal/Vulkan/planner), full Bindless texture indexing + Uber-DrawCall compaction, BBR-style adaptive `1↔2` in-flight pacing + ECN backpressure + VRR cadence ladder, and monotonic `FencingEpoch` across UI/Compositor/Airspace/Live Resize.
- **`0.1.3` (Compiler + Microarchitecture + Anti-HoL)**: `#[ui]` static subtree constant hoisting (`&'static TemplateBlueprint` + Dynamic Patch Table), 64-bit `mmap` virtual-memory `FrameBump` with Guard Page & Metal `NoCopy` fast path, homogeneous branchless primitive buckets, and QUIC-style 4-priority (`P0 > P1 > P2 > P3`) 0.5 ms preemptive scheduling.
- **`0.1.4` (Next-Gen GPU Shaders)**: Compile-time `octara-shader-compiler` Pass Fusion, Metal 3+ / Vulkan Mesh Shader hollow-border/shadow interior culling, Subgroup/SIMD-group compute prefix-sum binning, and Analytic/MSDF GPU vector text for high-scale (`> 3×`) & 3D transforms.

---

### `0.1.6`–`0.1.10` — Stable Core Kernel, Pluggable Optimization Isolation, Phosphor Icons & Kit Polish *(Released)*
- **Spec**: [33 — Stable Core Kernel, Pluggable Optimization Isolation & Unified Retained Pipeline](v2/33-unified-retained-pipeline-and-optimization-isolation.md)
- **`0.1.6` Wave 1 (Foundation Fixes, Unified Presentation, Unified FrameGraph & `RenderOptFlags` Isolation)**:
  - Fold macOS Keychain storage policy (`octara-secure-store`) and `octara bundle` custom `[[bin]]` / `ShellHook` support.
  - Unify non-transactional Metal presentation onto `command.presentDrawable()` before `commit()` on the GPU thread + `ShadowRing128` submission + decoupled progressive resize scanout timestamps.
  - Fix serial-queue FIFO `check_previous` semantics (preserving `DamageRect` & layer cache across continuous 60/120 Hz scroll / 2-in-flight frames), fold Root `Surface` / localized glass crop / `Crossfade` into one unified `FrameGraph` (zero full-screen `RGBA16Float` cliff on sRGB windows, zero full-screen Resolve on small damage), wire zero-alloc `SampleScratch` into `HostWindow::draw`, fixed-array PSOs, dirty-flagged `MTLResidencySet`, pooled transition textures, and formal `RenderOptFlags` (`-O0` vs `-O3` Differential Oracle).
- **`0.1.6` Wave 2 (Zero-Alloc Worker & Empirical Pruning)**:
  - Eliminate all 106/frame GPU worker Rust allocations (0 max end-to-end across Host + GPU worker), prune negative-ROI Metal subgroup dispatch and dense-column software `prefetch`, and outline heavy generic `octara-kit` fluent builder bodies (`-62.5 KB` raw / `-31.5 KB` stripped).
- **`0.1.7` (Zero-Legacy Single-Track Purge)**:
  - Delete the legacy display-list abstraction and legacy per-item drawing enum outright, replacing them everywhere with canonical `FrameScene` carrying upstream compiler dirty chunks and damage; delete the 3-way native prepare waterfall (`incremental.rs`, `chunk_leaves.rs`, `planner/spatial.rs`) and redundant atlas resolve-and-rebuild pass so Metal and Vulkan share one single-track retained planner and packet stream.
- **`0.1.8` (macOS Metal Low-Latency Presentation & Cold-Wake Pipeline)**:
  - Replace macOS `CAMetalDisplayLink` (which imposed a fixed 3–4 frame WindowServer floor on 60 Hz displays) with direct `CAMetalLayer::nextDrawable()`, enable `CAMetalLayer.framebufferOnly = true` (Apple Silicon AFBC / Direct-to-Display scanout, `-16.7 ms`) with `MTLLoadAction::DontCare` resolve passes and 3-drawable non-blocking swapchain pacing, and remove the focused-caret `FrameClockActivity::Low` (24 Hz) trap so discrete revisions submit immediately on demand (`0` Rust alloc/frame preserved).
- **`0.1.9` (Unified Apple `CADisplayLink` + `nextDrawable()` Clock)**:
  - Unify both macOS and iOS onto a single 232-line pure `CADisplayLink` + `CAMetalLayer::nextDrawable()` clock (`apple_frame_clock.rs`), deleting deprecated `CVDisplayLink`, `CAMetalDisplayLink`, `objc2-core-video`, and dead `set_frame_in_flight_limit` plumbing (`-381` net lines), enabling immediate `DrawTrigger::Wake` on iOS as well, and keeping M4 60 Hz steady (`30.5–48.0 ms` p95) and cold (`28.7–46.5 ms`) latency under 50 ms with `0` Rust alloc/frame.
- **`0.1.10` (Phosphor Icons `Regular`/`Fill`, `octara-kit` Slots & Built-In Theme Polish)**:
  - Replace Lucide with MIT-licensed **Phosphor Icons** (`@phosphor-icons/core@2.1.1`, 1,512 icons × 2 weights: `IconWeight::Regular` + `IconWeight::Fill`) in `octara-icons` with zero legacy shims and migrate all workspace consumers.
  - Polish `octara-kit` & `octara-headless`: `IconButton::icon_size(...)`, `Switch` dark-mode thumb (`AccentText`), off-track contrast (`SurfacePressed`) + `.style_track`/`.style_thumb`, `Segmented` intrinsic-width non-clipping + dark elevated highlight, `EmptyState` (`.style_icon`/`.style_title`/`.style_description`), `CommandPalette` (`Command::shortcut` + `.style_input`), sans-serif `Kbd` for crisp macOS modifier symbols (`⌘ ⇧ ⌥ ⌃ ⌫`), `Slider`/`Progress` track contrast (`SurfacePressed`), and modern `Primary` (`AccentPressed`) / `Destructive` button parts.
  - Refine `Theme::dark()` (native system blue `#0062D6` / `#0A6EE2` / `#0052B5` + pure white `AccentText`) and `Theme::light()` (warm amber `Warning` `#854B00`) while passing all WCAG AA 4.5:1 contrast gates.

---

### `0.2.0` — Tier-2 Platform Expansion: Windows, Android & High-Performance TUI *(Next)*
- **Windows**: DX12 GPU verification (`octara-render-dx12` FL 12_1 + SM 6.6), native titlebar Mica/Acrylic material, IME candidate positioning, multimodal clipboard, `WebView2` backend in `modules/octara-webview`, Windows Credential Manager / Toast Notifications / Tray / Global Hotkeys in `modules/*`, `.msi`/`.exe` packaging in `octara-cli`.
- **Android**: `HostSurfaceKind::Android` & `RawNativeSurface::Android`, `android-activity` / `SurfaceView` / JNI host bridge, TalkBack accessibility, Android `WebView` / Media / Picker / Biometrics / Haptics / Notifications module backends, `.apk`/`.aab` packaging in `octara-cli`.
- **Terminal (`octara-host-tui`)**: Additive Layer-3c 120 Hz terminal host ([Spec 29](v2/29-high-performance-tui-host.md)) built on feature-decoupled `LayoutKernel`, `16 B` zero-alloc `Cell` grid + SIMD diff, DEC Mode 2026 synchronized output, Kitty Keyboard Protocol, and dual `AltScreen` / `InlineScrollback` modes (0 GPU/font deps).

---

## 4. Release Discipline & Quality Gates

Every milestone from `0.0.8` through `0.1.0` must satisfy all of the following before tagging and publishing:
1. `python3 tools/check_layers.py` passes with zero core → module edges and zero authoring facade bypasses.
2. `cargo clippy --workspace --all-targets -- -D warnings` passes cleanly.
3. Cross-target checks pass for default `wasm32-unknown-unknown`, `wasm32-unknown-unknown --features webgpu`, `aarch64-apple-ios-sim`, and Linux target builds where applicable.
4. Full `cargo test --workspace` + `cargo test -p octara-cli --doc` + DST performance ceilings pass with zero failures.
5. Every official `modules/*` crate ships with a pure-Rust Headless `mock()`, declarative `octara-module.toml` (when OS metadata is required), and DST integration tests.
6. Architecture iron laws remain intact: zero `Rc` in `octara-runtime`, zero `std::thread` in `octara-render`, zero `Rc::new`/`RefCell`/`todo!()` in `octara-headless`/`octara-kit`/`octara-markdown`, zero `#[cfg(target_os)]` in native core orchestration.
