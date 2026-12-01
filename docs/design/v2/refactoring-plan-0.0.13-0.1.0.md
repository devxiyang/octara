# Octara Core Refactoring & Execution Plan (`0.0.13` → `0.1.0`)

> **Design premise**: Zero historical baggage, zero compatibility shims, zero `Rc` in core crates, zero `wgpu`/`naga` in default Apple and (post-`0.0.15`) Linux builds.  
> **Scope**: Concrete, wave-by-wave engineering plan executing [Spec 23](23-incremental-chunk-renderer-and-native-gpu-backends.md), [Spec 24](24-unified-compositor-and-author-custom-rendering.md), [Spec 25](25-cpu-layout-text-ceilings-and-gpu-compositor-motion.md), [Spec 26](26-engineering-dx-devtools-bundling-and-repro.md), and [Spec 27](27-app-runtime-spine-memory-qos-async-and-navigation.md) against the `0.0.12` baseline (`1834cac2`).

---

## 1. Milestone Sequence

| Release | Theme | Governing Specs | Key Outcome |
| --- | --- | --- | --- |
| **`0.0.13`** | **120 Hz Hardware-Ceiling Renderer, Unified Compositor & 4-Tier Custom Rendering** (Phases 0–4) | Specs 23 (R1–R3), 24, 25 | M4 rebuild frame `≤ 4.5 ms`, Live Resize `≥ 58/110 Hz`, TBDR/Dual-Kawase Liquid Glass at 120 Hz, `octara-shader-macros` AOT Tier-2 shaders, `CustomPass` + native escape hatch, zero `&wgpu::Device` custom paint debt |
| **`0.0.14`** | **High-Frequency System Modules & WebView Depth** | Spec 16 | `notifications`, `secure-store`, `desktop-shell`, `storage`, `share`, `network`, persistent `WKWebView` profiles/scripts/downloads |
| **`0.0.15`** | **Direct Linux Vulkan 1.3 (`octara-render-vulkan`) & App Runtime Spine** (Phase 5) | Specs 23 (R4), 27 | Default Linux builds reach `0 wgpu / 0 naga`; unified `MemoryPressure`, `AssetHandle`, QoS worker pool, `Resource`/`StreamSignal`, core `OpenUrl` + optional `Router` |
| **`0.0.16`** | **Complex Components, Vector PDF Export, `WebKitGTK` & Hardware Modules** | Planned Spec 28 | Virtualized `DataTable`, `TreeView`, `SplitPane`, gesture `BottomSheet`, `DatePicker`/`ColorPicker`, `CommandPalette`, `Form`, `FrameScene → PDF`, `WebKitGTK`, `biometrics`/`audio`/`camera`/`location` |
| **`0.1.0`** | **Production Beta: Engineering DX Moat & Core API Freeze** (Phase 6) | Spec 26 | Two-tier `octara dev`, Layer-4 `octara-devtools` HUD, one-command `octara bundle`, `.octara-repro` deterministic capture & CI replay, core API freeze |
| **`0.2.0`** | **Tier-2 Platform Expansion: Windows 11 & Android 13+** | Spec 23 (R5) | `octara-render-dx12` (SM 6.6 Bindless), `WebView2`, Android `octara-render-vulkan` (`AHardwareBuffer`) + JNI/TalkBack |

---

## 2. `0.0.13` Surgical Wave Breakdown (Phases 0 → 4)

### Phase 0 — Structural Decoupling, Multi-Window Isolation & Zero-`Rc` Core Hygiene
*Pure structural refactor with zero intentional behavioral regressions; unlocks multi-core layout and true multi-window Metal isolation.*

1. **Eliminate all residual `Rc` / `RefCell` in `octara-pipeline`**:
   - `render/octara-pipeline/src/text/{document.rs, editor_metrics.rs, mod.rs}`: Upgrade `Rc<Document>` / `Rc<Presentation>` to `Arc` so parallel layout workers can read/shape across threads.
   - `render/octara-pipeline/src/paint/mod.rs`, `render/octara-pipeline/src/lib.rs`, `render/octara-pipeline/src/a11y/publication.rs`: Remove `Rc<RefCell<Published>>` and remaining `Rc` wrappers so all core crates reach `0 Rc`.
2. **Isolate Multi-Window State in `octara-render-metal`**:
   - Split `MetalRenderer` (`render/octara-render-metal/src/lib.rs`) into process-wide shared **`MetalDeviceResources`** (`device`, `pipelines`, `glyphs`, `atlases`, `dummy`) and per-window **`MetalWindowState`** (`surface`, `attachments`, `retained`, `transitions`) keyed by `SurfaceId`, eliminating the `0.0.12` bug where two windows on one `MetalGpuDevice` evict each other's `surface` and `retained` plan every frame.
3. **Decompose oversized orchestrators**:
   - `render/octara-pipeline/src/layout/mod.rs` (1,593 LOC) → `kernel.rs`, `viewport.rs`, `slots.rs`, `anchor.rs`.
   - `render/octara-pipeline/src/paint/mod.rs` (1,278 LOC) + `scene.rs` (1,182 LOC) → `compiler.rs`, `chunk.rs`, `scene.rs`, `tracks.rs`.
- **Gate**: `python3 tools/check_layers.py`, `cargo clippy --workspace --all-targets -- -D warnings`, full `cargo test --workspace`, `106/106` GPU-required tests, zero `std::rc::Rc` across core crates, verified dual-window Metal rendering without cross-window surface thrashing.

---

### Phase 1 (Wave R1) — Apple Silicon Metal 3.2+ Hardware Ceiling (`octara-render-metal`, `octara-gpu`)
1. **Triple-Buffered Persistent `FrameRing` (`render/octara-render-metal/src/ring.rs`)**:
   - 3-slice `MTLStorageMode::Shared` ring arena synchronized via `MTLSharedEvent`, bound once per pass with `setVertexBufferOffset` / `setFragmentBufferOffset`.
   - Delete per-frame `DrawBuffers::new` `newBufferWithBytes` allocations (`10–11 → 0` allocations per rebuild frame).
2. **`CAMetalLayer.framebufferOnly = true` AFBC Direct-to-Drawable Fast Path (`metal_backend.rs`, `target.rs`)**:
   - Configure `framebufferOnly = true` and `maximumDrawableCount = 3` paired with engine-side `2-in-flight` `MTLSharedEvent` pacing.
   - `Raster::Full` (scrolling, animations, live resize, when `!resolve_output`): render directly into `CAMetalDrawable` (**0 `resolved` texture, 0 full-screen blit, full AFBC compression**).
   - `Raster::Damage(rect)` / `Raster::Reuse`: render damaged scissor region into retained private backing texture and composite to `drawable` via single-pass `Resolve` render pass.
3. **Zero Cold-Start Shader Stutter (`pipeline.rs`) & Metal 3.2+ `MTLResidencySet` (`residency.rs`)**:
   - Persist compiled core PSOs in disk-backed `MTLBinaryArchive` keyed by `(octara_version, shader_sha256, device.name, os_build)` and pre-warm core pipelines on worker init.
   - Attach one `MTLResidencySet` to `MTLCommandQueue` holding atlases, `FrameRing`, and retained backing/blur textures.
4. **Lock Apple Silicon `Apple7+` Floor**:
   - Remove non-Apple-Silicon discrete GPU / non-TBDR fallbacks; retain private depth strictly under `#[cfg(target_abi = "sim")]` for iOS Simulator.
- **Gate**: M4 hardware telemetry proves `0` per-frame `MTLBuffer` allocs on rebuilds, `0` blits on `Raster::Full`, cold-start PSO compile stutter eliminated, `106/106` GPU parity tests green, default macOS/iOS builds `0 wgpu / 0 naga`.

---

### Phase 2 (Wave R2) — Incremental `PaintChunk`, `AtlasHandle`, Parallel Layout & 60/120 Hz Live Resize
1. **Universal `PaintChunk` Model (`octara-model`, `octara-pipeline`, `octara-render`)**:
   - Introduce `PaintChunk` / `ChunkId` / `ChunkRef`; **delete** `Part::ScrollFrame`, `Part::TranslatedGroup`, `Part::ScrollContent`, `Part::MotionContent`, and `PaintScene::resting` full-scene flattening.
2. **`ChunkPlanCache`, Viewport Culling & `ChunkHeader` (`octara-render/src/plan/chunk_cache.rs`)**:
   - Cache pre-packed `ChunkInstances` by `(ChunkId, ContentRev, ScaleBits)`; cull chunks against `viewport.inflate(cull_margin)` before `schedule_pass` (`4,662 → ~1,100` active instances on M4).
   - Emit 32-byte `ChunkHeader { rank_base, spatial_slot, ancestor_clip, flags, clip_rect }` with per-render-pass `rank_base` reset and two-level clip evaluation.
3. **Generational `AtlasHandle(slot, epoch)` (`octara-render/src/plan/atlas.rs`)**:
   - Replace per-frame `HashMap<GlyphKey>` hashing on 0-upload rebuild frames with `O(1)` dense array + `epoch` checks (`1.33–1.62 ms → ≤ 0.05 ms`).
4. **Chunk-Driven Dirty Presentation (`prepare.rs`)**:
   - Delete the global `supports_damage` opt-out cliff; compute per-chunk dirty bounds (`< 60%` viewport → scissored backing + `Resolve`; `≥ 60%` → direct AFBC drawable).
5. **Visible-Viewport-First Live Resize & Multi-Core `Contain::LAYOUT` Parallel Layout (`octara-pipeline/src/layout/`)**:
   - During `in_live_resize()`, lay out only viewport-intersecting nodes/slots and mark offscreen/parked slots `DEFERRED_RESIZE_DIRTY`.
   - Fan out `≥ 4` independent dirty `Contain::LAYOUT` / `SlotOrigin` subtrees onto a lightweight persistent worker pool (deterministic single-thread mode under DST).
- **Gate**: M4 rebuild prepare+encode `≤ 0.8 ms`, `atlases.prepare ≤ 0.05 ms`, active instances `~1,100`, AppKit live resize `≥ 58 Hz` (60 Hz display) / `≥ 110 Hz` (120 Hz ProMotion) with `< 16.7 ms` final-size recovery.

---

### Phase 3 (Wave R3) — Unified GPU `CompositorSlot`, Liquid Glass & Large-Document `LineBlock`
1. **128-Byte `CompositorSlot` & Hardware-Aligned GPU/Cache Layouts (`octara-render`, `octara-render-metal`, `octara-pipeline`, `octara-host-web`)**:
   - Align `CompositorSlot` to exact `128 B` (`#[repr(C, align(128))]` in Metal `constant` address space, 1 Apple Silicon cache line per slot, `idx << 7` indexing) and pack dense data-plane GPU structs to exact power-of-2 sizes (`GlyphInst` `24 B → 32 B` carrying `byte_end`, `ShadowInst` `32 B`, `ImageInst`/`GradientInst` `64 B`, deleting `80 B` `LayerProjection`) with `half` shader varyings, `PaintChunk.feature_mask: u32` single-cycle fast-path short-circuiting, `SMALL_GRID_THRESHOLD = 32` (`128 B` exact cache line in `flat_tree.rs`), and sampled/budgeted LRU eviction (`≤ 0.15 ms`) in `ChunkPlanCache`.
   - Unify `ScrollTrack`, `Spring`, `FlipMode::{Clip, Scale}`, `Transform3D`, `Opacity`, and GPU `TextRevealTrack` (`GlyphInst.byte_end`).
   - Automatically bypass `QuadCore` integer-pixel core splitting on scaled or 3D-projected chunks; isolate overlapping group-opacity animations (`0 < opacity < 1`) into a cached single-frame `RGBA16Float` layer composited via `CompositorSlot.color_mul.a`.
   - Implement event-timestamp inverse `transform⁻¹` hit-testing + accessibility sync, plus DOM Web CSS (`matrix3d`, `clip-path`, reveal mask) parity.
2. **Apple Silicon TBDR + Dual-Kawase Liquid Glass (`backdrop.metal`) & P3/EDR**:
   - Tier A: 0-radius per-pixel TBDR Tile Shader / Programmable Blending (vibrancy, tint, blend modes, dithering — zero DRAM round-trip, zero 32 px tile seams).
   - Tier B: Scissored Dual-Kawase pyramid for all spatial blurs (`r > 0`) integrated with `SpatialTable` zero-rebuild scrolling and radius-$r$ `DamageRect` inflation.
   - Opt-in Display P3 / EDR (`wantsExtendedDynamicRangeContent`, `RGBA16Float`).
3. **Large-Document `LineBlock`, ASCII Monospace, `SegmentWidths` & Heavy Virtual List Upgrades (`octara-pipeline/src/text/`, `octara/src/view/list/`)**:
   - Partition large documents into 64-line `Quicklist`-style blocks with compact `u16` local offsets shaped strictly on demand (`viewport ± 1 screen`); bypass Parley/HarfRust per-line for ASCII-only monospace lines without ligatures.
   - Store a compact width-independent `SegmentWidths` SoA on each cached `Shape` so Taffy speculative probes, Live Resize, and `VirtualList v2` height recomputation run a zero-allocation pure-arithmetic `(line_count, max_line_width)` loop (verified by differential oracle against full `Parley`), materializing full Parley glyph lines only once for final visible nodes.
   - Upgrade `ExtentIndex` with width-aware `MeasureHeight<K, T>`, 4-slot flat inline `ExtentCache::by_width` LRU (zero heap alloc / zero hash lookup), `O(N)` `SumTree::rebuild_extents_linear`, and explicit `AnchorState::{End, Row}` dual-mode anchoring.
- **Gate**: Locked 120 Hz (`≤ 8.33 ms` p95) scrolling Markdown under live Liquid Glass (`0` CPU rebuilds, `0` blur seams); 10,000-line monospace edit `≤ 0.5 ms`; 100% hit-test accuracy during active Spring/FLIP/3D motion.

---

### Phase 4 (Wave R4) — 4-Tier Author Custom Rendering SPI & Legacy `wgpu` Custom Paint Purge
1. **New Optional Crate `core/octara-shader-macros`**:
   - Keep `octara-macros` 100% `naga`-free; compile single-source WGSL `octara_shader!` at compile time strictly for `CARGO_CFG_TARGET_OS` (Apple MSL → `MTLBinaryArchive`, Linux/Android AOT SPIR-V, Windows HLSL, Web WGSL).
2. **`ShaderMaterial`, `BackdropEffect`, `CustomPass` + Native Escape Hatch & Fenced `ExternalTextureHandle`**:
   - Full `PaintChunk` instanced batching for Tier-2 shaders, native `MTLCommandBuffer`/`MTLRenderCommandEncoder`/`MTLComputeCommandEncoder` escape hatch for Tier-3 `CustomPass`, `MTLSharedEvent` sync for Tier-4 `ExternalTextureHandle`, and deterministic DOM Web CSS/fallback parity.
3. **Zero-Legacy Purge**:
   - Delete `&wgpu::Device`-coupled `octara_render::gpu::custom::{canvas, retained_canvas, backdrop, transition}` and `Material::native_msl` outright.
- **Gate**: `check_layers.py` updated for `octara-shader-macros`, Apple default `0 wgpu / 0 naga`, Tier 1–4 examples & parity tests passing across macOS, iOS, Linux, Web, and DST.

---

## 3. Post-`0.0.13` Phases
- **`0.0.14` (Phase 5 — Foundation First)**: [Spec 28](28-hardware-native-kernel-and-algorithmic-ceilings.md) Layer-0 `core/octara-kernel` (`BitTree64`, `B32PrefixTree`, `FrameBump`, `ShadowRing128`, `BandAtlas`, `TileMask64`, Persistent GPU Chunk Pool, CPU Discretized Scanline occlusion/damage) + [Spec 27](27-app-runtime-spine-memory-qos-async-and-navigation.md) App Runtime Spine (`MemoryPressure`, `AssetHandle`, QoS worker pool, `Resource`/`StreamSignal`, `OpenUrl` + `Router`) + `render/octara-render-vulkan` (direct `ash` Vulkan 1.3, `0 wgpu / 0 naga` on default Linux).
- **`0.0.15`**: [Spec 16](16-high-frequency-modules.md) high-frequency OS modules + WebView persistence (built directly atop `0.0.14`'s QoS worker pool, `MemoryPressure`, and `OpenUrl` spine with zero rework).
- **`0.1.0` (Phase 6 — Three-Stage Convergence, absorbing `0.0.16` components, native print, `WebKitGTK` & 4 hardware modules without a standalone release)**:
  - **Stage 1 ([Spec 30](30-clean-sheet-style-ui-headless-and-kit.md), Waves U0–U3)**: 6-domain workspace layout, `StyleProp <= 16 B`, `LayoutStyleId`/`VisualStyleId`/`TextStyleId`, remove the string utility parser, short typed `Styled` + `&'static CompiledStyle`, `HotProps/RareProps`, unified `octara-headless` gestures, Fluent `octara-kit` + 120 Hz default `MotionToken` interactions.
  - **Stage 2 ([Spec 28](28-hardware-native-kernel-and-algorithmic-ceilings.md), Wave K4)**: Unified `EntitySlot` / `TopoSignalSlab` / `BlockFlatTree` / `DrawKey(u64)` / `O(N)` balanced wrapping / `O(1)` LCA / Myers fuzzy search + `p99.9`/`0 alloc` hardware CI gates.
  - **Stage 3 ([Spec 26](26-engineering-dx-devtools-bundling-and-repro.md), Waves D1–D2)**: Two-tier `octara dev`, Layer-4 `octara-devtools`, `octara bundle`, `.octara-repro`, Tier-1 CI matrix, and `0.1.0` core API freeze.
- **`0.2.0`**: Windows 11 (`octara-render-dx12` SM 6.6 + `WebView2`) and Android 13+ (`octara-render-vulkan` + `AHardwareBuffer` + JNI/TalkBack).
