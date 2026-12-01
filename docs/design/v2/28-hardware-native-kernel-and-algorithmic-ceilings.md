# Spec 28 — Hardware-Native Kernel Primitives, Power-of-2 Memory Architecture & Algorithmic Ceilings

> **Status**: Long-term architectural specification (`0.0.13` foundations → `0.0.14` → `0.1.0`)
>
> **Companion Specs**: [Spec 23](23-incremental-chunk-renderer-and-native-gpu-backends.md) (Incremental `PaintChunk` & Direct GPU Backends), [Spec 25](25-cpu-layout-text-ceilings-and-gpu-compositor-motion.md) (CPU Layout/Text Ceilings & `128 B` `CompositorSlot`), [Spec 27](27-app-runtime-spine-memory-qos-async-and-navigation.md) (App Runtime Spine & QoS Workers)
>
> **Premise**: Zero backwards compatibility, zero legacy shims, zero unmeasured complexity. Every custom primitive exists only where generic data structures leave a **3×–50× hardware gap** on 120–240 Hz general UI hot loops or 100k+ item views, and every primitive is guarded by a **100% deterministic Differential Oracle**.

---

## 1. Long-Term Silicon Horizon (2026–2032) & Four Architectural Pillars

Modern GUI frameworks plateau not because of one slow loop, but because their data representations create **impedance mismatches** between stages (`Input → Reactive → Tree → Layout → Text → Paint → GPU → Scanout`). Over the 2026–2032 hardware horizon — asymmetric P-core/E-core SoCs, 128-byte Apple Silicon cache lines, Unified Memory Architecture (UMA) / ReBAR, Metal 3.2/4 + Vulkan 1.3/1.4 + DX12 SM 6.6, and 120–240 Hz VRR OLEDs — Octara's general-purpose UI core converges on **four orthogonal architectural pillars**:

### Pillar 1 — Unified Generational Entity Spine (`EntitySlot` + SoA + `BitTree64`)
Traditional engines pay a 25–35% CPU tax translating between six disjoint ID spaces (`SignalId`, `ViewId`, `TaffyNodeId`, `ChunkId`, `CompositorId`, `A11yId`) via scattered `HashMap`s.
- **Target End-State**: One dense generational handle **`EntitySlot(u32)`** (`22-bit` dense slot index supporting `4,194,304` live entities + `10-bit` generation) across the entire engine spine.
- Topology (`BlockFlatTree`), interned styles (`StyleId(u32)`), layout geometry, paint chunk handles, `CompositorSlot` indices, and accessibility metadata live in parallel SoA columns indexed directly by `slot.index()` — **zero `HashMap` lookups across the frame critical path**.
- All dirty/visibility/animation flags (`dirty_style`, `dirty_layout`, `dirty_paint`, `in_viewport`, `has_motion`) share the exact same bit-space inside L1-resident **`BitTree64`** bitsets, turning multi-condition filtering into **1-cycle bitwise AND across 64 entities**.

### Pillar 2 — End-to-End Zero-Copy Rendering Pipeline (Direct GPU POD → Persistent UMA/ReBAR Pool)
- **Stage 1 (`0.0.13`) — Paint Emits GPU-Native Power-of-2 PODs Directly**: `PaintChunk` stores packed, power-of-2, hardware-aligned GPU payloads (`QuadInst`, `GlyphInst`, `ShadowInst`, `ImageInst`, `GradientInst`) directly, plus `feature_mask: u32` and `tile_mask: u64`. No intermediate abstract display-op translation pass on rebuild.
- **Stage 2 (`0.0.15`–`0.1.0`) — Persistent UMA / ReBAR GPU Chunk Pool**: Allocate a sub-allocated persistent GPU chunk pool (`MTLHeap` `StorageModeShared` on Apple Silicon UMA; `VmaPool` ReBAR on Vulkan 1.3). Editing 1 dirty chunk out of 200 writes its 2 KiB directly into its persistent GPU slot — **0 memcpy and 0 staging uploads for the 199 clean chunks**.
- **Stage 3 — Linear `DrawKey(u64)` Bucketing**: Replace `O(N log N)` comparison sorts on draw commands with bit-packed `DrawKey(u64)` 2-pass Radix/Counting compaction directly into the upload ring, minimizing PSO and atlas switches in strictly linear `O(N)` time.

### Pillar 3 — Heterogeneous Four-Lane Lock-Free Execution

| Lane | Hardware Target & QoS | Core Primitives | Hard Invariants |
| :--- | :--- | :--- | :--- |
| **Lane 0 — UI & Input Conductor** | 1× P-Core (`UserInteractive`) | `TopoSignalSlab`, `BitTree64`, `TileMask64`, `FrameBump`, `O(1)` LCA | **Zero** hot-path `malloc`, **zero** large-tree `Drop`, **zero** disk/codec I/O |
| **Lane 1 — Parallel Layout & Text** | P-Core Pool (`align(128)` work-stealing) | `BlockFlatTree` disjoint `&mut` slicing, `LineBlock`, `AsciiFastScanner`, `SegmentWidths`, `B32PrefixTree` | Deterministic single-thread inline mode under DST (bit-identical output) |
| **Lane 2 — 120/240 Hz Compositor** | 1× P-Core (`UserInteractive`) | `ShadowRing128`, `128 B CompositorSlot`, `FrameRing`, `BandAtlas`, `DrawKey(u64)` | Scrolling, Spring, Liquid Glass, and Text Reveal stay locked at 120/240 Hz even if Lane 0 rebuilds for 12 ms |
| **Lane 3 — Async E-Core Offload** | E-Core Pool (`Background` / `Utility`) | `lazy_drop` (Redis `UNLINK`), image decode/mipmaps, `MTLBinaryArchive` flush, cold eviction | Never blocks Lane 0 or Lane 2 |

### Pillar 4 — Database-Grade Reliability & Admission Law (TigerBeetle / FoundationDB Discipline)
Custom bit-level data structures are strictly forbidden unless they pass **four mandatory engineering gates**:
1. **Compile-Time Hardware Contract Assertions**: Every GPU or cache-aligned type enforces `const _: () = assert!(size_of::<T>() == ... && align_of::<T>() == ...)` plus `bytemuck::NoUninit` (zero uninitialized padding).
2. **100% Differential Oracle Coverage**: Every custom primitive MUST ship with a 15–30 line brute-force reference oracle (`Vec` / `BTreeMap` / `HashSet` / full `Parley`) and a deterministic property fuzzer executing **≥ 100,000 randomized operations** verifying exact bit-for-bit / `0.00 px` equivalence.
3. **Strict Empirical Admission Threshold**: A custom primitive may remain in the repository **only if** hardware benchmarks prove **`≥ 3×` hot-path speedup** OR **`≥ 5×` p99.9 tail-latency reduction** OR **zero-allocation elimination** over standard Rust collections. Otherwise, delete it and use `std`.
4. **Tail-Latency & Hardware-Counter CI Gates**: Track **`0` per-frame heap allocations**, **`p99.9` frame time**, GPU pass/blit counts, and cache-miss counters (`kpc` / `perf`) — never optimize for misleading mean FPS alone.

---

## 2. Code Organization: Thin Layer-0 Kernel Primitives (`octara-core::kernel` → `core/octara-kernel`)

To keep bit operations, SIMD intrinsics, and cache-line padding out of authoring and domain code, Wave K1 registers `core/octara-kernel` as a zero-dependency, `no_std + alloc` Layer-0 crate in `tools/check_layers.py`. The kernel's long-term module layout includes:

```text
core/octara-kernel/src/   (Layer 0 · 0 external deps · 100% Safe public API · 100% Oracle-fuzzed)
├── slot_key.rs       # EntitySlot (22-bit idx + 10-bit gen) + CachePadded<T> (align 128)
├── bit_tree.rs       # BitTree64 (3-level 64-ary bitset: 262,144 slots in 32.5 KiB L1)
├── bump.rs           # FrameBump (16 KiB page-aligned linear arena + BumpVec<'frame, T>)
├── block_tree.rs     # BlockFlatTree (B=128 DFS pre-order blocks + subtree_len O(1) skip)
├── prefix_tree.rs    # B32PrefixTree (128 B cache-line 32-ary SIMD prefix sum)
├── tile_mask.rs      # TileMask64 (8x8 screen bitmask) + 4-lane SIMD SoA AABB + Morton Z-order
├── lru.rs            # SampledLru (<=0.15 ms budget) + TinyLru<4> stack array LRU
├── ring.rs           # ShadowRing128<T, N> (128 B cache-padded shadow-pointer SPSC ring)
├── band_atlas.rs     # BandAtlas (size-class 16/32px horizontal bands + Clock-Hand local eviction)
├── topo_slab.rs      # TopoSignalSlab (CSR flat edges + epoch + [u64; 4] depth-bucket eval)
├── scanline.rs       # Discretized O(K log K) occlusion culling & minimal-area damage strip merger
├── lca.rs            # Euler Tour + Method of Four Russians O(1) LCA
├── bit_search.rs     # Myers / Bitap u64+SIMD bit-parallel fuzzy & ASCII fast scanners
└── lazy_drop.rs      # Off-thread E-core deferred destructor queue
```

- Every file stays concise (**150–350 lines**), encapsulates all `unsafe`/SIMD internally, and exposes strictly safe, idiomatic Rust types to Layers 1–4 (`octara-tree`, `octara-runtime`, `octara-pipeline`, `octara-render`, `octara`, and external SPI plugins).

---

## 3. Binary & Power-of-2 Audit of Existing Engine Hot Paths

A direct hardware-layout audit of the codebase identified **nine concrete non-power-of-2 or cache-hostile hot-path layouts**. Every item below is scheduled for zero-legacy replacement:

| Current Codebase Location | Audited Issue | Hardware Cost | Target Hardware-Optimal Replacement | Target Wave |
| :--- | :--- | :--- | :--- | :--- |
| `octara-render/src/plan/glyph_instance.rs:19` & `glyph.metal:21` | **`GlyphInst == 24 B`** (`128 / 24 = 5.33`) | Every 3rd/6th glyph straddles 2 Apple Silicon 128 B cache lines; GPU address math requires `(id<<4)+(id<<3)` | Upgrade to **exact `32 B` (`1 << 5`)** carrying `byte_end: u32` (`TextRevealTrack`) + flags: 4 glyphs per 128 B line, zero straddling, `id << 5` | **`0.0.13` Wave R3** |
| `octara-pipeline/src/flat_tree.rs:18` | **`SMALL_GRID_THRESHOLD = 24`** (`96 B`) | Wastes 32 B of a 128 B cache line; non-SIMD count; falls back to `FxHashMap<(i32,i32), Vec<u32>>` | Raise to **`32`** (`32 × 4 B = 128 B` exact 1 cache line, `u32` mask / 4-lane SIMD); upgrade large grid from `FxHashMap` to **Morton Z-order power-of-2 open-addressing table** (`CELL_SIZE = 128.0 = 2⁷`) | **`0.0.13` Wave R3 / `0.0.15`** |
| `octara-render/src/gpu/pipeline.rs:21` & `plan/instances.rs` | **`LayerProjection == 80 B`**; legacy `GradientInst 80 B`, `ShadowInst 64 B`, `ImageInst 96 B` | Cache-line straddling & multiply-based indexing on GPU | Delete `LayerProjection` via **`128 B` `CompositorSlot`**; pack `ShadowInst` **`32 B`**, `GradientInst` **`64 B`**, `ImageInst` **`64 B`**, `QuadInst` **`64 B`**, `ChunkHeader` **`32 B`** | **`0.0.13` Wave R3** |
| `octara-tree/src/dirty_bitmap.rs:14-42` | `DirtyBitmap::insert` writes `FxHashMap` whenever `generation != 1` | After slot reuse in long-lived sessions, 90% of `O(1)` bitmap inserts degrade into `FxHashMap::insert` | Replace `FxHashMap` with flat dense `Vec<u32>` generation column + small recycled-in-frame list; add L2 root `u64` to form L1-resident **`BitTree64`** | **`0.0.15`** |
| `octara-tree/src/lib.rs:128` | **`NodeCore <= 48 B`** (`128 / 48 = 2.67`) | Every 3rd node straddles two 128 B cache lines during linear tree scans | Compact hot `NodeCore` to **exact `32 B`** (fold `authored_pointer_events_none` into `NodeFlags`; store epoch deltas / move cold `semantics_rev` out) OR pad to **exact `64 B`** merging hot `subtree_end` | **`0.0.15` / `0.1.0`** |
| `octara-runtime/src/graph/list/seq.rs` | Binary implicit Treap + `24 B` `OrderSlot` (`u128` midpoint) | Height ~17–22 pointer chases per `scroll_y` lookup on 100k rows; 24 B stride; multi-instruction `u128` arithmetic | Replace with **`B32PrefixTree`** (`32 × f32 = 128 B` exact 1 cache line, height 3–4 for 1M rows, branchless NEON SIMD) | **`0.0.15`** |
| `octara-render-metal/src/ring.rs:12,64` | **`FRAMES = 3`** (`% 3` stepping; `3 × 2^k` total bytes) | Non-power-of-2 ring capacity & modulo stepping | Use **`FRAMES = 4`** (`(slot + 1) & 3` single-cycle bitmask, exact `2^k` page-aligned total heap) while keeping `2-in-flight` `MTLSharedEvent` pacing | **`0.0.15`** |
| `octara-render-metal/src/atlas/upload.rs:9` | **`ALIGNMENT = 4`** bytes per staging row | Sub-optimal narrow bus copies on Apple Silicon Blit Encoder | Align `bytesPerRow` to **`64 B` (minimum `16 B`)** for full-width GPU DMA bursts | **`0.0.13` / `0.0.15`** |
| `octara-host-web/src/measure.rs:8` & `octara-runtime/src/arena/mod.rs:28` | Web `STRIDE = 20` (`80 B`); `ReactiveId` spends `24` bits on `runtime_id` | Non-SIMD128 stride in Wasm; `16.7M` concurrent runtimes wastes 16 bits that could guard generation exhaustion | Align Web measure buffer stride to **`16` or `32` floats** (`v128` aligned); tighten long-term `ReactiveId` to **`8-bit runtime + 32-bit node + 24-bit generation`** | **`0.1.0`** |

---

## 4. Hardware-Native Core Primitives Specification (Layer 0)

### 4.1 `BitTree64` — Three-Level 64-ary L1-Resident Bitset
- **Geometry**: `L0: u64` (1 word) → `L1: [u64; 64]` (512 B) → `L2: [u64; 4096]` (32 KiB) = **32.5 KiB total** (fits completely inside a single P-core L1d cache), indexing **`64³ = 262,144` dense entity slots** (automatically spills to dynamic `Vec` only above 262k).
- **Operations**:
  - `set(slot)`: 3 bitwise ORs (`~1 ns`).
  - `next_set(from)`: 3 hardware `trailing_zeros()` (`tzcnt`) instructions (`~2 ns`), skipping tens of thousands of clean entities in constant time.
  - Multi-predicate intersection (`dirty_paint & in_viewport & !parked`): **64 entities evaluated per CPU cycle**.

### 4.2 `FrameBump` — Page-Aligned Per-Thread Linear Frame Arena
- Backing slab allocated at **`16 KiB` Apple Silicon page boundaries** (`4 KiB` on x86_64/Wasm).
- Transient per-frame structures (`BumpVec<'frame, T>`: culled chunk indices, draw keys, layout probes, pass segments, damage strips) allocate via single pointer addition (`~0.5 ns`, zero `malloc` lock traffic).
- End of frame resets `cursor = 0` in **1 integer store** (no `Drop` loop for `Copy` POD payloads), reusing the exact same L1/L2/TLB-hot physical pages every frame.

### 4.3 `BandAtlas` — Size-Class Horizontal Slab Atlas (Zero Full-Atlas Flushes)
- Exploits UI typography's physical distribution: 95%+ of live glyphs fall into **6–8 discrete pixel-height classes** (`16, 24, 32, 40, 48, 64, 96, 128 px` at 2×/3× Retina).
- Partitions the `Texture2DArray` pages into fixed-height horizontal bands quantized to **16 px / 32 px multiples** (matching Apple Silicon Morton/Z-order GPU texture tile blocks so glyph sampling minimizes cross-tile texture cache splits).
- Each band maintains a compact slot occupancy bitset and a **Redis Clock-Hand cursor**:
  - Insertion = `O(1)` size-class lookup + `tzcnt` (zero 2D guillotine tree splits or fragmentation merges).
  - Eviction = in-place evict only the coldest 16 slots in the saturated band and bump their generational `AtlasHandle.epoch` — **catastrophic full-atlas wipes are structurally impossible**.
  - Oversized icons/images (`> 128 px`) route cleanly to a dedicated general 2D shelf page so they never fragment glyph bands.

### 4.4 `ShadowRing128<T, N>` — False-Sharing-Free Cross-Core SPSC Channel
- Producer owns `#[repr(C, align(128))]` Cache Line 0 (`head: AtomicUsize`, `cached_tail: usize`); Consumer owns Cache Line 1 (`tail: AtomicUsize`, `cached_head: usize`); capacity `N` is strictly power-of-2 (`idx & (N - 1)`).
- Producer reads consumer's atomic `tail` **only** when `head - cached_tail == N` (and consumer reads `head` only when `cached_head == tail`), eliminating cross-core P-core ↔ E-core cache-line bouncing on 99.9% of messages (`~5 ns` latency).

### 4.5 `TileMask64` + 4-Lane SIMD SoA AABB Culling
- Maps the active viewport to an `8×8` coarse tile grid encoded as a single **`u64` register** (`frame_damage_mask`).
- Every `PaintChunk` precomputes its `tile_mask: u64` in `O(1)` bit shifts. Testing overlap against arbitrary frame damage rects collapses to **1 CPU instruction**: `(chunk.tile_mask & frame_damage_mask) != 0`.
- Chunk bounding boxes live in 4 contiguous SIMD-aligned arrays (`min_x[]`, `min_y[]`, `max_x[]`, `max_y[]`). A 4-lane NEON/SSE/Wasm-SIMD128 pass culls **4,096 chunks in `< 2 µs`**.

### 4.6 `TopoSignalSlab` — CSR Flat Graph + Depth-Bucket Glitch-Free Reactive Propagation
- Replaces per-signal subscriber `Vec`s and propagation `HashSet`/`BinaryHeap` allocations with a **Compressed Sparse Row (CSR)** edge slab, per-node `(depth: u8, dirty_epoch: u32)`, and a 256-level depth bitmask `[u64; 4]`.
- Marking dirty sets `dirty_epoch = current_epoch` and 1 bit in `depth_buckets[depth]`; draining scans `depth_buckets` via `tzcnt` from depth `0..255` — guaranteed glitch-free topological evaluation in **`O(dirty_nodes)` with zero heap allocations and zero recursion**.

---

## 5. General-UI Algorithmic Ceilings (Hardware-Filtered)

Only algorithmic breakthroughs that are **flat-array, cache-line friendly, SIMD/bit-parallel, and Oracle-verifiable** are admitted into Octara's core kernel. Pointer-heavy structures (e.g., pointer Splay trees, dynamic pointer Link-Cut Trees) are explicitly rejected.

### 5.1 `B32PrefixTree` — 32-ary Cache-Line SIMD Prefix-Sum Tree
- **Structure**: 32-ary cache-line-aligned prefix tree where every internal node stores exactly **`32 × f32 = 128 B` (1 Apple Silicon L1 cache line)**. Searching `scroll_y → row_index` executes a branchless NEON SIMD comparison across all 32 lanes + `popcount`.
- **GUI Ceiling Unlocked**: A 4-level tree indexes **`32⁴ = 1,048,576` variable-height rows in ≤ 3 cache-line reads (~15 ns)**, replacing binary Treap pointer chasing (`~17–22` hops) for `VirtualList` and standard `DataTable`.

### 5.2 Offline Discretized Scanline (Klee's Measure) — Exact Occlusion Culling & Minimal Damage Strips
- **Structure**: `O(K log K)` coordinate-compressed sweep-line over the `K` visible opaque rounded-rect cores (`QuadCore`, typically `K = 50–250` → **`< 5 µs`** on CPU).
- **GUI Ceiling Unlocked**:
  1. **Zero-Overdraw Occlusion Culling**: Directly eliminates wasted fragment shading behind opaque cards (including full-coverage shadow overdraw) by discarding 100%-occluded opaque chunks and splitting partially occluded shadows before GPU submission.
  2. **Minimal-Area `DamageRect` Decomposition**: Replaces crude bounding-box unions (which turn two blinking corner cursors into a 100% full-screen redraw) with exact disjoint dirty strips in `< 1 µs`.
  3. *(Compositing rule)*: Any chunk carrying `HAS_BACKDROP_BLUR` or `0 < opacity < 1` is excluded from occluders and inflates downstream damage by blur radius $r$.

### 5.3 Sqrt-Decomposition Block Pre-Order Tree (`BlockFlatTree`, `B = 128`) + `StyleInternPool`
- **Structure**: Partitions the flat DFS pre-order tree into unrolled blocks of **`B = 128` nodes (~2–4 KiB, L1-resident)** with per-node `subtree_len: u32` and split/merge thresholds `2B` / `B/2`, paired with content-addressed `StyleId(u32)` style interning.
- **GUI Ceiling Unlocked**: Preserves 99% sequential prefetcher speed, O(1) `i += subtree_len` clean/offscreen subtree skipping, and zero-lock Rust `&mut` slice splitting for parallel `Contain::LAYOUT`, while keeping mid-tree node insertions/deletions at **~20 ns** (`< 1 KiB` L1 `memmove`).

### 5.4 Decision-Monotonicity Concave 1D DP (`O(N)` Balanced Line Breaking)
- **Structure**: Operates directly atop Wave R3's **`SegmentWidths` SoA** (`O(1)` prefix-sum interval widths) using a monotonic deque / Wilber-SMAWK 1D concave DP solver.
- **GUI Ceiling Unlocked**: Computes **LaTeX / Knuth-Plass-grade balanced & pretty paragraph wrapping (`text-wrap: balance | pretty`) in strictly `O(N)` linear time with zero heap allocations** — enabling print-quality typography at 120 Hz live resize.
- Native quality wrapping minimizes over-width advance and line count before comparing line shape. Balance charges squared slack on all lines. Pretty leaves the terminal line ragged and penalizes a terminal line with one segment. Runs that need the full Parley line breaker use its regular layout.

### 5.5 Method of Four Russians `O(1)` LCA + Bit-Parallel Myers / Bitap & `AsciiFastScanner`
- **`O(1)` LCA**: Euler tour + 64-node block bitmask lookup table (Method of Four Russians) computes `LCA(prev_hover, next_hover)` in **3 CPU instructions** for 240 Hz `mouse_leave` / `mouse_enter` / focus-scope bubbling without walking ancestor chains.
- **Bit-Parallel Text & Filter Kernels**:
  - **Myers / Bitap (`u64` + NEON)** evaluates 64-character fuzzy edit distance / subsequence scoring in 5 bitwise instructions — filtering **100,000 command-palette items in `< 0.5 ms`** at 120 Hz.
  - **`AsciiFastScanner`** scans 16 bytes/cycle (`vceqq_u8` / SWAR `u64`) to prove pure-ASCII non-ligature `LineBlock` runs and bypass Parley/HarfRust (`100 KiB` measured in `< 10 µs`).

### 5.6 Release Performance Gates

The release CI job measures warm native projection and publication for scroll
updates and single-node visual style edits. Each workload checks zero Rust
heap allocations and a p99.9 CPU frame time within the 120 Hz budget of
`8.33 ms`. The fixture prepares each tree delta before timing projection.

The runtime, renderer, and text tests check warm allocations during reactive
propagation, stable draw compaction, and paragraph break selection. The search
check requires p99 below `0.5 ms` for each query over 100,000 synthetic command
labels, with index construction measured separately.

Run the kernel comparisons with `cargo run --release -p octara-kernel --example hardening_bench`.
The workloads cover short deadline churn versus an ordered map, independent event
cursors versus scanning retained history, static membership misses versus a hash
set, and four-entry prefetch lookahead over an indexed column. The allocation
tests reserve their storage before timing timer, event, and filter operations.
The three-probe membership filter uses the segmented construction described by
[Graf and Lemire](https://arxiv.org/abs/2201.01174).

---

## 6. Phased Zero-Rewrite Evolution Matrix

Every earlier milestone lays the exact ABI and handle boundary required by the next milestone — zero throwaway prototypes:

| Release | Landed Kernel & Algorithmic Deliverables | Hard Verification Gate |
| :--- | :--- | :--- |
| **`0.0.13` (Wave R3–R4)** | `128 B CompositorSlot` (`constant` AS), `GlyphInst 32 B` (`byte_end`), `ShadowInst 32 B`, `ImageInst`/`GradientInst 64 B`, `LayerProjection` deleted, `PaintChunk.feature_mask`, `SampledLru` (`≤ 0.15 ms`), `TinyLru<4>` `ExtentCache::by_width`, `LineBlock` + `AsciiFastScanner` + `SegmentWidths` SoA, `SMALL_GRID_THRESHOLD = 32` | M4 `≤ 0.8 ms` incremental rebuild; 120 Hz Markdown + Liquid Glass; 10k-line edit `≤ 0.5 ms`; `0.00 px` Differential Oracle vs Parley; `0 Rc` / `0 wgpu` Apple default |
| **`0.0.14` (Wave K1)** | Extract Layer-0 **`core/octara-kernel`** (`check_layers.py` enforced); replace `DirtyBitmap` `FxHashMap` with `BitTree64`; replace `Seq<K>` Treap with **`B32PrefixTree`**; introduce **`FrameBump`**, **`ShadowRing128`**, **`BandAtlas`**, **`lazy_drop`**, **`TileMask64`** + SIMD AABB + Morton grid, `FrameRing` `FRAMES = 4`, `upload.rs` 64 B DMA alignment, **Persistent GPU Chunk Pool** (`MTLHeap` / Vulkan `ReBAR`), and **CPU Discretized Scanline** occlusion & minimal damage strips | 100k-step Differential Oracle fuzzing per kernel primitive; `≥ 3×` micro-bench speedup proof; `0` per-frame heap allocs on warm scroll/edit; `0` full-atlas flushes |
| **`0.1.0`** | Unified **`EntitySlot(u32)`** spine, **`TopoSignalSlab`**, **`BlockFlatTree`** (`B = 128`) + **`StyleInternPool`**, **`NodeCore`** exact `32 B`/`64 B` alignment, Web `measure.rs` `STRIDE = 16/32` SIMD128, **`DrawKey(u64)`** Radix compaction, **`O(N)` Monotonic-Queue balanced wrapping**, **`O(1)` Four-Russians LCA**, **Myers/Bitap** `< 0.5 ms` 100k fuzzy search; lock `p99.9` + `0 alloc` CI hardware gates | Tier-1 four-platform CI matrix + `p99.9` frame budget + `0` cross-layer `HashMap` lookups in hot frame path |
