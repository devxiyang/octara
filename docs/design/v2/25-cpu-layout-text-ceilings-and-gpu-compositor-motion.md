# Spec 25 — CPU Parallel Layout/Text Ceilings, 60/120 Hz Live Resize & Analytic GPU Compositor Motion

> **Design premise**: Zero historical baggage, zero compatibility shims, zero frame-rate hardcoding.  
> **Goal**: Match Spec 23's native GPU hardware ceilings on the CPU and compositor sides — achieving sub-4 ms Live Resize (`≥ 58 Hz` on 60 Hz / `≥ 110 Hz` on 120 Hz ProMotion), multi-core `Contain::LAYOUT` subtree layout & shaping, `O(1)` incremental editing on 10,000+ line code/Markdown documents, and zero-main-thread GPU-evaluated Spring / FLIP / `TextRevealTrack` / 2.5D-3D motion.

---

## 1. CPU-Side Hardware Ceilings (`octara-pipeline::layout` & `octara-pipeline::text`)

`0.0.12` already decoupled paragraph shaping (`Shape`) from exact-width line breaking (`LineLayout`) inside a thread-safe `Send + Sync` `FontRegistry` + `ShapeCache` (`32 MiB`). Four structural bottlenecks remain between `0.0.12` and true CPU hardware ceilings:

### 1.1 Visible-Viewport-First Live Resize (`21.36 Hz → 60 / 120 Hz`)
During continuous window drag resize (`WindowRuntime::in_live_resize()`):
1. **Viewport intersection gate**: `LayoutKernel` evaluates layout and line breaking immediately **only** for mounted nodes and `VirtualSlots` intersecting the live viewport (`viewport.inflate(0.25 * extent)`).
2. **Deferred offscreen reconciliation**: Parked `ResidencyPool` slots and offscreen `Contain::LAYOUT` subtrees set a single `DEFERRED_RESIZE_DIRTY` flag instead of re-wrapping synchronously on the drag frame. Deferred subtrees reconcile lazily on scroll-in or across budgeted idle frames after `end_live_resize`.
3. **End-to-end resize synergy**: Combined with Spec 23's `FrameRing` (zero per-frame `MTLBuffer`/Vulkan allocations) and `framebufferOnly = true` direct-to-drawable presentation (zero backing texture reallocations or full-screen blits), live-resize frames drop from `~45 ms` to **`≤ 4.0 ms`** on Apple M-series hardware (`< 16 ms` final-size recovery on mouse-up).

### 1.2 Multi-Core Subtree-Parallel Layout & Text Shaping
Because `SlotOrigin` and `Contain::LAYOUT` subtrees receive fixed outer box constraints from their parent and cannot affect sibling geometry during measurement:
- `LayoutKernel` extracts independent dirty `Contain::LAYOUT` / `SlotOrigin` subtrees into a flat work slice.
- When `dirty_subtrees.len() >= 4` (window resize, initial chat/feed mount, large `DataTable` expansion), work fans out across Octara's lightweight persistent worker pool (zero `tokio`, zero `rayon` dependency bloat), executing **Parley line breaking + subtree Taffy layout in parallel** against the shared `Arc<FontRegistry>` and `ShapeCache`.
- The main thread performs a linear `O(K)` merge of resolved subtree extents and projected `Frame`s.
- Deterministic Simulation Testing (DST) runs the exact same scheduler deterministically on a single thread when `VirtualClock` / deterministic mode is active.

### 1.3 Large-Document Incremental Line-Block Engine (`10,000+` Lines)
Single-`Layout` per text/editor node (`octara-pipeline/src/text/document.rs`) scales poorly on large code files and multi-thousand-line Markdown blocks:
1. **Logical `LineBlock` partitioning (`Quicklist` pattern: Piece-Table + 64-line contiguous blocks)**:
   - Large editable/read-only documents partition into fixed 64-line contiguous blocks (`BLOCK_LINES = 64`), combining `O(1)` localized edits with hardware-prefetcher-friendly linear scans.
   - Block-local span/glyph byte offsets use **`u16`** (instead of 8-byte `usize`) — cutting per-span metadata by `4×` (Redis `SDS` compact-header principle).
   - Shaping and line-breaking run **strictly on demand** for visible blocks `± 1` viewport screen.
   - Single-character edits dirty only the touched `LineBlock` (**`O(1)` edit latency** regardless of total file length; resident glyph memory is bounded by viewport height, not document size).
2. **ASCII Monospace Fast Path (20–50× faster code/log layout)**:
   - For monospace text styles (`Editor`, fenced code blocks, log viewers) without ligatures, lines satisfying `line.is_ascii()` bypass Parley/HarfRust BiDi and shaping completely — computing line wraps and glyph positions directly from a pre-cached 128-entry ASCII advance & glyph-ID lookup table (`AtlasHandle` ready!).
   - Any line containing non-ASCII UTF-8, RTL/BiDi characters, emoji, or enabled OpenType ligatures falls back **per-line** seamlessly to full Parley/HarfRust shaping with zero visual mismatch.

### 1.4 Zero-Allocation Arithmetic Text Measurement (`SegmentWidths` SoA)
Inspired by width-independent pre-measurement architectures (e.g. `pretext`), each shaped paragraph (`Shape` in `octara-pipeline/src/text/shape_cache.rs`) extracts a compact, width-independent **Structure-of-Arrays (`SegmentWidths`)** directly from Octara's own HarfRust/Parley shaping output (zero browser-quirk reverse-engineering tables, 0.00 px exact agreement with Octara's own renderer):

```rust
pub struct SegmentWidths {
    pub widths: Box<[f32]>,         // Atomic segment advance widths (words, spaces, CJK, inline objects)
    pub flags: Box<[u8]>,           // Break kind bits (text, space, preserved_space, tab, hard_break, object)
    pub simple_fast_path: bool,     // True when pure numeric accumulation matches Parley line breaks exactly
    pub natural_width: f32,         // Precomputed max-content single-line / explicit-break width
}
```

- **Measurement-only hot path (20–50× faster than `Parley::break_all_lines`)**:
  - When Taffy probes speculative widths during Flex/Grid layout, during continuous **Live Resize**, or when `VirtualList v2`'s `ExtentIndex` recomputes heights across thousands of rows on a width change, Octara runs a zero-allocation numeric loop `measure_line_stats(&SegmentWidths, max_width) -> (line_count, max_line_width)` (`~100 ns`/paragraph, 0 heap allocations, 0 `Vec<Line>`/`LineItem` builds, 0 BiDi passes).
  - Full `Parley::break_all_lines` glyph materialization runs **at most once per visible text node** at its final settled width — preserving 100% UAX #9 BiDi and complex-script glyph fidelity while removing speculative line-breaking from the layout hot path.
- **Zero-search shrink-wrap & exact virtual scrollbars**: `max_line_width` enables exact chat-bubble shrink-wrap in a single arithmetic pass, and recomputing 10,000 cached message heights on resize completes in `~1–2 ms` in Rust.
- **Web Host Parity (Opt-In)**: `octara-host-web` can mirror this width-independent arithmetic measurement via offscreen `Canvas2D.measureText` in the JS bridge to eliminate DOM reflows and scrollbar jitter in `VirtualList v2` without shipping HarfBuzz/Parley into `.wasm`.
- **Memory Safety**: `SegmentWidths` lives inside the bounded, `MemoryPressure`-evictable `ShapeCache` (Spec 27) — never pinned unboundedly for 100k offscreen rows.

### 1.5 Heavy Virtual List Height Oracle, `ExtentCache` LRU & Dual-Mode Anchoring
Decoupling row height knowledge from ECS node mounting closes the last UX glitches on 10,000+ row Markdown/chat/log feeds (`ui/octara/src/view/list/extent_index.rs`):
1. **Width-Aware `MeasureHeight<K, T>` & `DocumentCache` Height Oracle**:
   - Replace width-blind `EstimateHeight = Fn(&K, &T) -> f32` with width-aware `MeasureHeight = Fn(&K, &T, f32) -> f32` (backed by `DocumentCache` + `SegmentWidths` SoA for Markdown blocks, fixed line counts for code fences, and probed aspect ratios for media).
   - Recomputing exact heights for 10,000 rows on resize or jump-to-index runs in `~1–2 ms` of pure arithmetic with **0 node mounts and 0 Taffy runs**, enabling first-frame exact scroll-to-bottom and jump-to-row with zero scrollbar thumb bounce.
2. **Inline-Bounded `ExtentCache::by_width` LRU & `O(N)` `SumTree` Rebuild**:
   - Replace `ExtentCache::by_width`'s unbounded `FxHashMap<u32, ...>` with a **flat 4-slot inline array LRU** (`[Option<(u32, ...)>; 4]`, Redis `listpack` inline-first rule: zero hashing, 1 cache line, never persisting intermediate widths during `in_live_resize()`, trimmed on `MemoryPressure::Warning`).
   - Add `SumTree::rebuild_extents_linear` (`O(N)` bottom-up prefix-sum refresh on width change) while preserving `SumTree`'s `O(log N)` incremental insert/remove/streaming-row updates.
3. **Dual-Mode `AnchorState::{End, Row { key, offset }}`**:
   - Explicitly distinguish `AnchorState::End` (initial chat open and bottom-locked AI streaming: viewport bottom stays pinned across resizes and token growth) from `AnchorState::Row { key, offset }` (user scrolled up to read: top visible row holds `0 px` drift across resizes), reconciling strictly against host-reported rounded `scroll_offset` rather than accumulating floating-point deltas.

---

## 2. Analytic GPU Compositor Motion & 2.5D/3D Convergence (`CompositorSlot`)

`0.0.12` already provides continuous, velocity-preserving analytic `Spring` (`SNAP`, `SETTLE`, `REFLOW`, `GLIDE`, `POP`, `MORPH`) and `TextRevealTrack` in `octara-model::motion`, plus GPU `SpatialTable` for pure 2D translation. However, animating opacity, color/tint, FLIP size/scale, `Transform3D`, or streaming `TextRevealTrack` currently forces CPU `PaintScene::sample` + full GPU instance rebuilds every 8.33 ms.

### 2.1 Unified 128-Byte Cache-Line-Aligned GPU `CompositorSlot`
Spec 25 upgrades `SpatialTable` into a single dense GPU **`CompositorSlot`** table (uploaded into the Spec 23 `FrameRing` in `constant` address space and indexed directly by `ChunkHeader.compositor_slot`). Rather than an awkward 96-byte struct that straddles Apple Silicon's 128-byte cache lines, `CompositorSlot` pads cleanly to **exact `128 B`** (`#[repr(C, align(128))]` — `100` active slots = only `12.8 KiB` total, enabling 1-cache-line fetches, `idx << 7` bit-shift addressing, and zero 2D/3D side-table indirection):

```rust
#[repr(C, align(128))]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct CompositorSlot {
    pub transform: [f32; 16],    // 64 B: 2D scroll/overscroll + FLIP translate/scale + Transform3D Mat4
    pub color_mul: [f32; 4],     // 16 B: Analytic opacity + hover/press tint multiplier
    pub clip_delta: [f32; 4],    // 16 B: Animated clip inset/expansion (sharp-text accordion/drawer/bubble)
    pub reveal_tint: [f32; 4],   // 16 B: Optional streaming frontier tint color
    pub reveal_frontier: f32,    //  4 B: Analytic TextRevealTrack byte frontier
    pub reveal_trail: f32,       //  4 B: Streaming fade/gradient trail width (UTF-8 bytes)
    pub flags: u32,              //  4 B: Bit 0: 2D fast path | Bit 1: 3D projective | Bit 2: reveal active
    pub _pad: u32,               //  4 B -> exact 128 B
}
```

Every active animation evaluates its exact analytic formula (`ScrollTrack`, `Spring`, `Fade`, `TextRevealTrack`) at `DisplayPulse.target` on the render worker under the `Valid Horizon` contract and writes only changed 128-byte slots — **zero main-thread Reactive/Layout wakeups and zero `PaintChunk` rebuilds**.

- **Exact Group Opacity semantics**: Multiplying `color_mul.a` per instance in the shader is used strictly for non-overlapping leaf chunks (`ChunkFlags::NON_OVERLAPPING` or `TextRevealTrack`). Any multi-layer subtree with overlapping children animating `0.0 < opacity < 1.0` rasterizes once into a cached `RGBA16Float` layer texture on the first animated frame and composites that single textured quad using `CompositorSlot.color_mul.a` across all subsequent frames (`~0.05 ms` GPU, zero chunk rebuilds, zero Porter-Duff double-blending artifacts).

### 2.2 Crisp-Text-First FLIP Layout Transitions (`FlipMode`)
When layout moves or resizes a tracked element from `First` to `Last`:
- Main thread runs `LayoutKernel` **once** for the final settled `Last` geometry and publishes the updated `PaintChunk`.
- The compositor records the delta `(First → Last)` and drives an analytic `Spring` (`Invert → Play`) inside `CompositorSlot`:
  - **`FlipMode::Clip` (Default)**: Animates translation via `transform` and visible reveal bounds via `clip_delta` (plus corner-radius clamping) so **text and borders stay 100% pixel-sharp with zero stretching** — ideal for accordions, sidebars, expanding chat bubbles, and list insertions.
  - **`FlipMode::Scale` (Opt-In)**: Animates full `Translate * Scale` matrix inside `transform` (automatically bypassing Spec 23's integer-pixel `QuadCore` split while scaled to avoid 1 px core/fringe seams) — ideal for media thumbnails, cards, hero image zoom, and modal popovers.
- **DOM Web parity**: `octara-host-web` maps `CompositorSlot` motion onto native CSS `transform: matrix3d(...)`, `clip-path: inset(...)`, `opacity`, and CSS reveal masks so authoring APIs stay 100% identical across all four Tier-1 platforms without pulling native layout/render crates into `.wasm`.

### 2.3 Continuous `Gesture → Spring` Velocity Handoff
Interactive gestures (`BottomSheet` drag, swipe-to-dismiss, pinch-zoom rebound, 3D perspective card tilt) feed pointer/touch `VelocityTracker` exit velocity `(vx, vy, v_scale, v_rot)` directly into `Spring::retarget_with_velocity`:
- During drag: `1:1` input-coalesced updates write directly into `CompositorSlot.transform`.
- On release: handoff to the analytic GPU `Spring` preserves exact instantaneous velocity across the release boundary with **zero 1-frame discontinuity**.

### 2.4 GPU-Evaluated AI Streaming `TextRevealTrack`
To make streaming LLM output (e.g. Octoii chat streams) effortless at locked 120 Hz:
- Cached `GlyphInst` carries a 4-byte `byte_end: u32` field (UTF-8 byte offset inside the text chunk).
- When `CompositorSlot.flags` enables reveal, the fragment/vertex shader computes each glyph's instantaneous alpha and optional frontier tint directly from `(slot.reveal_frontier - glyph.byte_end) / slot.reveal_trail`!
- Result: **120 Hz silky streaming text fade/gradient reveal with 0 CPU glyph rebuilding** while tokens glide in between network chunks.

### 2.5 Unified 2.5D / 3D & Zero-Copy External Media Compositing
External textures (`Spec 24 Tier 4`: 3D engine viewports, 4K HDR video via `CVPixelBuffer` / `dma_buf` / `AHardwareBuffer` with `MTLSharedEvent` / Vulkan Timeline Semaphore sync) live inside ordinary `PaintChunk`s bound to a `CompositorSlot`. Consequently, live 3D scenes and hardware video automatically participate in:
- `FlipMode::{Clip, Scale}` transitions;
- `Gesture → Spring` sheets and drawers;
- `Transform3D` perspective transforms;
- Rounded SDF clipping and overlaid Liquid Glass `backdrop-filter` — all inside **one unified 120 Hz GPU frame**.

### 2.6 Inverse `CompositorSlot` Hit-Testing & Accessibility Alignment
Because scroll tracks, FLIP transitions, Spring sheets, and `Transform3D` cards evaluate analytically in `CompositorSlot` without waking the main-thread layout engine, pointer hit-testing and accessibility geometry MUST remain visually exact ("what you see is what you click and read"):
- **Event-timestamp inverse projection**: Hit-testing evaluates the active `CompositorSlot` chain at `event.time`, applying the exact inverse transform `transform⁻¹` (collapsing to a simple 2D offset subtraction when bit 0 is set, or full 4×4 inverse projective ray intersection when bit 1 is set) and intersecting with the live animated `clip_delta` rect.
- **Accessibility synchronization**: AccessKit (macOS/Linux) and `UIAccessibility` (iOS) project settled geometry immediately and sample active `CompositorSlot` bounds on accessibility queries or upon motion rest (`rest_at`), preventing ghost focus rings or mis-targeted VoiceOver frames during Spring/FLIP motion.

---

## 3. Acceptance Gates & Differential Oracle Discipline

Every fast path introduced by Specs 23–25 MUST pass an automated **Differential Oracle** test suite verifying exact equivalence against its authoritative ground-truth engine:
- **`SegmentWidths` SoA** vs. full `Parley::break_all_lines` (`0.00 px` width & exact line-count parity across Latin, CJK, Arabic/RTL, soft-hyphen, and Emoji corpora);
- **ASCII Monospace Fast Path** vs. full `Parley` (exact glyph position parity);
- **Parallel `LayoutKernel`** vs. single-threaded DST `LayoutKernel` (bit-identical `Rect`s & text metrics);
- **GPU `PaintChunk` / `CompositorSlot` / Metal / Vulkan** vs. CPU Reference Renderer (`≤ 1 LSB` pixel parity).

| Metric | Target Ceiling |
| --- | --- |
| AppKit / Wayland Live Resize cadence | `≥ 58 Hz` (60 Hz panel) / `≥ 110 Hz` (120 Hz ProMotion); `< 16.7 ms` final-size recovery |
| Parallel subtree layout (`≥ 4` dirty `Contain::LAYOUT` slots) | `≥ 2.5×` wall-clock speedup on 4+ P-cores; bit-identical output to single-threaded DST |
| 10,000-line monospace code/Markdown document single-char edit | `≤ 0.5 ms` text re-layout (`O(1)` single `LineBlock`, ASCII fast path) |
| 10,000-row virtual list width-change height recomputation (`SegmentWidths` + `SumTree`) | `≤ 2.0 ms` total, `0` node mounts, `0 px` anchor drift (`AnchorState::{End, Row}`) |
| Active Spring / FLIP / Opacity / `TextRevealTrack` animation frame | `0` main-thread Reactive/Layout wakeups, `0` `PaintChunk` rebuilds, `≤ 2.0 ms` total frame time on M4 |
