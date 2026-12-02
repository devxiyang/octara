# Octara GPU-Driven Architecture Specification

> **Architectural Mandate:**
> **Zero backward compatibility. Zero legacy code. Zero shims.**
>
> Octara targets modern unified-memory and bindless GPU hardware directly as a single-track, two-layer GPU-driven UI engine. No legacy GPU fallbacks, no dual-track render planners, no CPU software rasterizer (`CpuRenderer`), and no transitional compatibility adapters are preserved when migrating onto this architecture.

---

## 1. First Principles & Hard Hardware Floor

### 1.1 Hardware Reality
On modern laptops, desktops, and mobile devices, a traditional UI framework saturates a single CPU performance core (event handling, reactive graph, layout, text shaping, scene traversal, instance packing, batch sorting, allocations) while the adjacent 10–40 core GPU sitting on the same unified memory bus remains over 95% idle. Under modern silicon power models (Race-to-Sleep), executing wide data-parallel UI work on the GPU in `0.3–0.6 ms` and letting the entire SoC power-gate to `0 Hz` when idle is simultaneously an order of magnitude faster and more power-efficient than keeping a single CPU core boosted for milliseconds.

This specification inverts the engine paradigm:

> **The GPU owns the persistent visual world (`GpuScene`) and executes all `O(N)` visual, geometric, culling, rasterization, and compositing work autonomously. The CPU becomes a deterministic, microsecond-scale, zero-allocation Sparse Control Plane.**

### 1.2 Mandatory Hardware Floor (Zero Fallback Branches)

| Target | Mandatory Hardware / API Floor | Representative Devices | Eliminated Legacy Complexity |
| :--- | :--- | :--- | :--- |
| **Apple (macOS / iOS / iPadOS)** | **Apple Silicon only (`MTLGPUFamilyApple7+`: M1+ / A14+)** — **Metal 4 primary** on **macOS 26+ / iOS 26+** with **Metal 3.2 baseline** on **macOS 15.4+ / iOS 18.4+** (100% shared ABI & `.metallib`, thin submission shell only) | All Apple Silicon Macs and iPhone 12+ | No Intel Macs, no `StorageModeManaged`, no `CVDisplayLink` / `CADisplayLink`, no non-UMA or non-TBDR code paths, no dual shaders or planners |
| **Linux / Windows / Android** | **Vulkan 1.3 Modern Profile** (`dynamicRendering`, `synchronization2`, `timelineSemaphore`, `bufferDeviceAddress`, full Bindless `descriptorIndexing` with `>= 16,384` sampled-image slots, Subgroup `BASIC \| BALLOT \| ARITHMETIC \| SHUFFLE`, `shaderFloat16`, `drawIndirectCount`, `scalarBlockLayout`, `maxComputeWorkGroupInvocations >= 256`, `subgroupSize >= 16`) + zero-fork auto-upgrades for **Vulkan 1.4** (`dynamic_rendering_local_read`), `VK_EXT_device_generated_commands`, and `VK_EXT_mesh_shader` | Mainstream GPUs since 2019–2020 (RTX 20+, RDNA+, Intel Xe+, Snapdragon 8 Gen 1+, Mali Immortalis, Mesa 24+ / `lavapipe`) | No OpenGL, no Vulkan 1.0–1.2, no legacy `VkRenderPass`, no per-draw descriptor rebinding, no `octara-render::plan`, no production CPU raster fallback |
| **Web** | `octara-host-web` evolves independently on DOM (+ opt-in WebGPU Compute/Indirect subset) | Modern browsers | Native Metal 3.2 / Vulkan 1.3 architecture is never constrained by WebGPU feature gaps |

- **Unsupported hardware**: Fails fast at initialization with a structured `octara-model` diagnostic (`DiagnosticCode::UnsupportedGpuHardware`).
- **Headless Linux CI**: Runs the exact same Vulkan 1.3 GPU-driven pipeline on Mesa `lavapipe` (which implements BDA, Bindless, Subgroups, Dynamic Rendering, and FP16).

### 1.3 Core Architectural Decisions

1. **Remove `CpuRenderer` completely (`octara-render/src/cpu.rs`)**: Logic, interaction, layout, and accessibility tests continue to execute purely on CPU inside `octara-inspect`. All pixel and visual parity tests execute on real GPU offscreen readback (Metal 3.2 on Apple Silicon, Vulkan 1.3 `lavapipe` on headless Linux CI).
2. **Repurpose `octara-render` in place**: Delete the legacy display-list planner, CPU rasterizer, CPU mipmap generator, and CPU path/glyph rasterizers; reshape `octara-render` into the sole cross-backend `GpuScene` `#[repr(C)]` ABI, Uniform 64-Prim Page allocator, offline curve band builder, generic GPU extension contracts, and hardware capability diagnostics.
3. **Full-GPU text and vector pipeline (zero `swash` / `zeno` on the render hot path)**: Font outlines are parsed once on E-core workers into read-only quadratic Bezier segments stored in global `CurveBuf`. Small body text (`<= ATLAS_MAX_PX`, default `48px`) is rasterized directly by a lightweight GPU Tile Render Pass into a global `StorageModePrivate` `R8Unorm` Glyph Atlas (preserving Apple Silicon hardware lossless compression with zero CPU staging copies). Large text (`> ATLAS_MAX_PX`), zoomed/rotated text, SVGs, and arbitrary vector paths render analytically in fragment shaders via Slug-style quadratic Bezier banding. Because both share `CurveBuf`, setting `ATLAS_MAX_PX = 0` switches seamlessly to 100% analytical text if hardware power profiling favors it.
4. **Native handwritten core shaders + Rust-generated shared ABI headers**: Core engine shaders (~8 fixed shaders) are written natively in MSL 3.2 (unlocking `MTLIndirectCommandBuffer`, `[[color(0)]]`, `imageblock`, Mesh Shaders, and `simd_prefix_exclusive_sum`) and Slang/GLSL → SPIR-V 1.6. `octara-render`'s build script generates byte-identical `gpu_scene_abi.metal.h` and `gpu_scene_abi.glsl` along with a compile-time layout hash `GPU_SCENE_ABI_VERSION`. `octara-shader-compiler` remains focused on user-authored `PaintProgram` shaders.
5. **Single cross-platform byte-exact ABI**: Zero Apple-specific fields leak into `octara-render`. Metal 3.2 validates the architecture end-to-end first, followed immediately by Vulkan 1.3 parity (including `lavapipe` CI) and removal of the legacy Vulkan path.
6. **Zero-stall CPU Hit-Test & AccessKit consistency**: `WorldSpatial` is double-buffered in UMA `StorageModeShared` (`slot = frame_index & 1`). The CPU reads `WorldSpatial[(frame - 1) & 1]` lock-free with zero GPU stalls for hit-testing, native cutout input routing, and accessibility bounds.
7. **Media in Bindless + interactive native views via Punch-Through Cutout**: Video and camera streams bypass airspace completely via `IOSurface` / `DMABUF` zero-copy Bindless textures (with automatic hardware Display Overlay bypass when fullscreen and unoccluded). Interactive native views (such as `WKWebView`) sit beneath the primary `CAMetalLayer` / Wayland surface and are revealed via `PrimKind::NativeCutout` with atomic `CATransaction` / `wl_subsurface_set_sync` synchronization on movement frames, eliminating the legacy snapshot-freeze state machine (`airspace.rs`).
8. **Multi-window shared asset context + Uniform 64-Prim Page Pool + 4 MB Segmented Super-Blocks**: Process-wide `GpuContext` shares PSOs, `CurveBuf`, `GlyphAtlas`, and `BindlessTextureTable`; each window owns an independent `WindowGpuState` with its own display clock, logical-pixel paged scene (zero rebuild across DPI/EDR monitor moves), 64-prim fixed pages (zero external fragmentation, 1:1 aligned to 64-thread workgroups / `2 x 32` SIMD-groups), 4 MB zero-copy growth segments, and epoch-delayed lock-free reclamation.
9. **First-class generic GPU extension contracts**: `octara-render` exposes four general-purpose, zero-overhead extension hooks (`GpuComputeExtension`, `GpuMaterialExtension`, `GpuMeshExtension`, `GpuProfilerHook`) so ecosystem crates and custom render passes plug directly into the same command stream and single TBDR render pass with zero copies and zero forks.

---

## 2. System Topology (Two-Layer Autonomous GPU-Driven Engine)

```mermaid
flowchart TB
    subgraph L1["Layer 1: Sparse Control Plane (CPU)"]
        PCore["P-Core Main Thread (Deterministic < 0.2ms, 0 alloc)\nInput Coalesce · octara-runtime · octara-tree (Hot/Cold SoA)\nIncremental Local Taffy (Containment) · Write Dirty 64-Prim Pages\nZero-Stall Read of WorldSpatial[frame-1] for Hit-Test & AccessKit"]
        ECore["E-Core Background Pool (QoS Utility)\nFont Outline Extraction -> Shared CurveBuf · Offscreen Shaping\nImage Container Decode · AccessKit Tree Projection"]
    end

    subgraph UMA["Persistent Unified Visual World (Global GpuContext + Per-Window WindowGpuState)"]
        Scene["GpuScene Paged Slab (octara-render)\n8B Push Constant scene_root_ptr -> SceneRoot (L1 Constant Cache)\nSegmentTable(16x4MB) · PrimPageDesc(64 prim/page) · PageOrder[]\nSpatialNode · WorldSpatial[2] · TrackTable · Paragraph/WordSpan · CodeGrid\nAnchorTable · ScrollbarTable · Shared CurveBuf / GlyphAtlas / BindlessTextureTable"]
    end

    subgraph L2["Layer 2: Autonomous GPU-Driven Engine (Metal 3.2 / Vulkan 1.3)"]
        S1["Stage 1 [Compute — Motion & Spatial Propagation]\nSpring/Scroll/TextReveal/Caret Solver · any_track_active Idle Check\nHierarchical WorldTransform & WorldClip -> WorldSpatial[cur]\nGPU Anchor Auto-Flip · Procedural Scrollbars/Sticky · Focus/Hover"]
        S15["Stage 1.5 [Compute — On-Demand Text & Geometry Expansion]\nGPU Parallel Resize Word-Wrap (200 paragraphs / O(1) Monospace)\n4B-Cell Code Grids · Selection/Search/Caret Gen · Prefix-Sum Lists\nExtension Hook: GpuComputeExtension (PreCull)"]
        S2["Stage 2 [Compute — 64-Prim Page Culling, Compaction & ICB Encoding]\n1 Workgroup (64 lanes) = 1 PrimPage (Coalesced, Zero Tail Latency)\nAuto Opaque-Core Split · Order-Preserving Prefix Sum (Opaque F2B / Alpha B2F)\nMetal: GPU-Encoded ICB · Vulkan: RunDesc + Indirect · GPU Picking"]
        S3["Stage 3 [Compute / Micro-Pass — On-Demand Atlas & Media Prep]\nGPU Self-Rasterized Private R8Unorm Glyph Atlas (+ LRU Stamps)\nMipmaps · Premultiply · Display-P3 / XDR EDR Color Transforms\nExtension Hook: GpuComputeExtension (PreRender)"]
        S4["Stage 4 [Hardware TBDR + Tile SRAM + Mesh Shaders]\nTwo GPU-generated indirect ranges in one render pass\nMemoryless Depth16 (0 DRAM) Early-Z / Hardware HSR\nSlim half4 PSOs · Analytic Erf Shadows · Slug Beziers · NativeCutout\n[[color(0)]] & imageblock Tile Shaders · Material/Mesh/Profiler Hooks"]
        Disp["Pull-Based Display Engine (Per-Window Clock)\nApple: CAMetalDisplayLink (<= 1 VSync, 0Hz Idle) + CATransaction Native Sync\nLinux: Wayland wp_presentation + wl_subsurface · IOSurface/DMABUF Direct"]
    end

    PCore -->|"Dirty 64-Prim Page Writes\nScroll Frame Updates Scalars Only"| Scene
    Scene -.->|"WorldSpatial[frame-1] + GpuFrameFeedback\nZero-Stall UMA Read"| PCore
    ECore -->|"Shared CurveBuf / Decoded Textures Ready"| Scene
    Scene --> S1 --> S15 --> S2 --> S3 --> S4 --> Disp
    Disp -.->|"Late-Sample Display Clock Pull"| PCore
```

### 2.1 Workspace Crate Responsibilities & Deletions (Enforced by `tools/check_layers.py`)

| Crate | Target Role | Deleted Legacy Components |
| :--- | :--- | :--- |
| `octara-model` | Identities, Style IR, input protocols, `DiagnosticCode::UnsupportedGpuHardware` | Legacy enum display stream: `paint/{buckets,chunk,frame_scene,item,picture}.rs` |
| `octara-tree` | In-place Hot/Cold SoA storage built on `NodeArena`, absorbing `FlatTree` | Hot-path `HashMap` lookups |
| `octara-runtime` | Reactive graph, 5-phase Cycle, persistent resettable Frame Arena | Steady-state heap allocations on hot cycles |
| `octara-pipeline` | Incremental local Taffy (Containment boundaries) + initial Parley shaping → writes dirty 64-prim pages, tracks, anchors, and paragraphs directly into `GpuScene` | `flat_tree/*`, `airspace.rs`, `paint/{chunk,scene,compiler,scrollbars}.rs`, high-frequency CPU `layout/anchor.rs` path |
| `octara-render` | Cross-backend `GpuScene` `#[repr(C)]` ABI, Uniform 64-Prim Page + 4 MB Segment allocator, offline curve banding, generic GPU extension contracts, hardware diagnostics | `plan.rs`, `cpu.rs` (`CpuRenderer`), `shape.rs`, `paths.rs`, `glyphs.rs`, `optimizations.rs`, `image_mips.rs` |
| `octara-render-metal` | Pure Apple7+ Metal 3.2 autonomous engine (shared `GpuContext`, per-window `WindowGpuState`, Compute + ICB + Bindless + `MTLResidencySet` + Tile/Mesh Shaders) | Per-frame CPU scene streaming, 9-slice shadow cache, CPU `swash`/`zeno` rasterization, all runtime probes & fallbacks |
| `octara-render-vulkan` | Pure Vulkan 1.3 isomorphic GPU-driven engine (BDA, Bindless, Subgroups, Dynamic Rendering, `drawIndirectCount`) | Legacy `VkRenderPass`, per-draw descriptor sets, dependency on `octara-render::plan` |
| `octara-gpu` | Thin device/swapchain/`CAMetalLayer` lifecycle + `IOSurface`/`DMABUF` zero-copy import | Background encoding worker threads, non-UMA staging paths |
| `octara-host-native` | Strict Pull-Based display engine (`CAMetalDisplayLink` on Apple, `wp_presentation` on Wayland) + Punch-Through native view sync | `CADisplayLink`/`CVDisplayLink`, multi-frame FIFO stacking, native snapshot freeze logic |
| `octara-inspect` | Pure-CPU semantic, layout, interaction, and a11y simulation & replay; pixel captures delegate to real GPU offscreen readback | All dependencies on `CpuRenderer` |

---

## 3. `GpuScene` Persistent Memory Contract (`#[repr(C)]` ABI)

All structs are strictly **16-byte aligned** and byte-identical between Metal 3.2 and Vulkan 1.3. Every Compute, Vertex, Mesh, and Fragment stage receives a **single 8-byte root pointer (`SceneRootPush`)** via Metal `setBytes` or Vulkan Push Constants (guaranteeing compliance with Vulkan 1.3's 128-byte minimum push constant limit and single-cycle GPU L1 constant-cache reads).

`octara-render` computes and exports a compile-time layout hash `GPU_SCENE_ABI_VERSION: u64` from all ABI struct definitions.

### 3.1 Root Pointer, 4 MB Segment Table & `SceneRoot`

```rust
/// Passed to every shader stage as an 8-byte push constant / setBytes payload.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SceneRootPush {
    pub scene_root_ptr: u64,         // *const SceneRoot (constant-cached in GPU L1)
}

/// Up to 16 x 4 MB segments = 64 MB (~4M primitives) per window with zero-copy, zero-stall growth.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SegmentTable {
    pub header_segments: [u64; 16],  // Each points to a 4 MB PrimHeader page segment
    pub payload_segments: [u64; 16], // Each points to a 4 MB fixed-slot payload page segment
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SceneRoot {
    // --- 64-bit GPU Pointers (MTLBuffer.gpuAddress / VkDeviceAddress) ---
    pub segment_table_ptr: u64,      // *const SegmentTable
    pub page_descs_ptr: u64,         // *const PrimPageDesc (uniform 64-prim pages)
    pub page_order_ptr: u64,         // *const u32 (painter's order active page IDs)
    pub chunk_bounds_ptr: u64,       // *const ChunkBounds (coarse subtree AABB culling)
    pub spatial_nodes_ptr: u64,      // *const SpatialNode
    pub tracks_ptr: u64,             // *const MotionTrack
    pub anchors_ptr: u64,            // *const AnchorConstraint
    pub scrollbars_ptr: u64,         // *const ScrollbarDesc
    pub paragraphs_ptr: u64,         // *const ParagraphDesc (GPU parallel resize word-wrap)
    pub word_spans_ptr: u64,         // *const WordSpan
    pub code_grids_ptr: u64,         // *const CodeGridDesc (4B-cell monospace grids)
    pub selections_ptr: u64,         // *const SelectionRange (GPU highlight/caret generation)
    pub world_spatial_ptr: u64,      // *mut WorldSpatial (active slot of double-buffered UMA table)
    pub curve_bands_ptr: u64,        // *const CurveTable (shared bands, curves, and index streams)
    pub glyph_table_ptr: u64,        // *mut GlyphAtlasEntry (global shared, GPU-populated + LRU)
    pub bindless_textures_ptr: u64,  // Global shared argument buffer / descriptor heap root
    pub visible_opaque_ptr: u64,     // *mut u32 (Front-to-Back, Stage 2 output)
    pub visible_alpha_ptr: u64,      // *mut u32 (Back-to-Front, Stage 2 output)
    pub frame_feedback_ptr: u64,     // *mut GpuFrameFeedback (active slot of double-buffered UMA readback)

    // --- Dynamic Per-Frame Scalars (scroll/hover frames update only these fields) ---
    pub frame_time_s: f64,
    pub frame_index: u64,            // Monotonic frame counter for GlyphAtlas LRU stamping
    pub viewport_px: [f32; 2],       // Physical viewport dimensions
    pub inv_viewport_px: [f32; 2],
    pub pointer_px: [f32; 2],        // Enables 0-CPU-repaint hover spotlight / edge highlight / tilt
    pub scale_factor: f32,           // Logical-to-physical multiplier (0 scene rebuild on DPI change)
    pub focused_spatial_id: u32,     // GPU morphing focus ring target
    pub prev_focused_spatial_id: u32,
    pub hovered_spatial_id: u32,
    pub page_order_count: u32,
    pub spatial_node_count: u32,
    pub active_track_count: u32,
    pub anchor_count: u32,
    pub scrollbar_count: u32,
    pub dirty_paragraph_count: u32,
    pub selection_count: u32,
    pub max_spatial_depth: u32,
    pub flags: u32,                  // PICKING | EDR | HAS_NATIVE_CUTOUT | PROFILER_ACTIVE
    pub code_grid_count: u32,
    pub track_values_ptr: u64,       // *mut [f32; 4] (one sampled value per motion track)
    pub prefix_lists_ptr: u64,       // *const PrefixListDesc (optional variable-size list layouts)
    pub prefix_list_count: u32,
    pub _pad: u32,
    pub backdrop_parameters_ptr: u64, // *const BackdropParameters
    pub extension_parameters_ptr: u64, // *const [f32; 4]
    pub spatial_extras_ptr: u64,     // *const SpatialExtra
    pub primitive_tables_ptr: u64,   // Backend GPU remaps and dynamic primitive data
    pub track_velocities_ptr: u64,   // *const [f32; 4], indexed alongside GpuMotionTrack
    pub _tail: [u32; 2],
}
```

The first 256 bytes contain the fixed scene fields. The appended list,
optical, extension, and spatial tables extend the root to 320 bytes. The push
payload remains 8 bytes.

### 3.2 Double-Buffered UMA Readback (Zero GPU Stall)

```rust
/// Double-buffered in StorageModeShared (UMA) / Host-Visible Coherent memory.
/// CPU reads slot [(frame - 1) & 1] lock-free for Hit-Test, AccessKit geometry,
/// and native cutout hit routing without ever waiting on the active GPU frame.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WorldSpatial {
    pub world_origin: [f32; 2],      // Logical screen-space origin after spring/scroll/sticky/anchor
    pub world_scale: [f32; 2],
    pub world_clip: [f32; 4],        // Intersected logical clip rect [x0, y0, x1, y1]
    pub clip_radii: [f32; 4],
    pub world_opacity: f32,
    pub flags: u32,                  // VISIBLE | CLIPPED_OUT | ANCHOR_FLIPPED
    pub anchor_shift: [f32; 2],     // World-space correction applied to anchored nodes
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GpuFrameFeedback {
    pub any_track_active: u32,       // 0 => all tracks settled -> pause DisplayLink (0Hz sleep)
    pub picked_node_packed: u32,     // Top-most hit (z_order << 20 | hit_id) under pointer_px
    pub visible_opaque_count: u32,
    pub visible_alpha_count: u32,
    pub glyph_miss_count: u32,       // > 0 triggers Stage 3 GPU glyph rasterization
    pub scene_primitive_count: u32,
    pub indirect_draw_count: u32,
    pub _pad: u32,
}
```

### 3.3 Uniform 64-Prim Pages, Hierarchy, Motion Tracks, Anchors & Scrollbars

```rust
/// Uniform 64-primitive page: mathematically zero external fragmentation and
/// exact 1:1 alignment with 64-thread GPU workgroups (2 x 32-lane SIMD-groups).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PrimPageDesc {
    pub spatial_id: u32,
    pub chunk_id: u32,               // Parent ChunkBounds index for coarse multi-page culling
    pub segment_and_count: u32,      // bits 0..7: prim_count (1..=64), bits 8..15: segment_idx (0..15)
    pub page_in_segment: u32,        // Fixed-stride page slot (64 * 16B = 1 KB headers)
    pub payload_page_slot: u32,      // Fixed-stride payload slot (64 * 32B = 2 KB payloads)
    pub z_base: u32,                 // Monotonic painter-order prefix
    pub flags: u32,                  // Dynamic geometry requires per-primitive culling
    pub _pad: u32,
    pub local_bounds: [f32; 4],      // Logical AABB in owning SpatialNode coordinates
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ChunkBounds {
    pub spatial_id: u32,
    pub flags: u32,
    pub _pad: [u32; 2],
    pub local_bounds: [f32; 4],      // Coarse subtree AABB for skipping offscreen multi-page groups
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SpatialNode {
    pub parent: u32,                 // u32::MAX for root
    pub depth: u16,                  // 0..max_spatial_depth (UI typically 4..12)
    pub flags: u16,                  // HAS_CLIP | ROUNDED_CLIP | STICKY | TRANSFORM_2D | ANCHORED | SCROLL
    pub track_offset_id: u32,        // MotionTrack index for scroll/spring translation
    pub track_opacity_id: u32,       // MotionTrack index for opacity fade
    pub local_origin: [f32; 2],
    pub local_scroll: [f32; 2],
    pub local_clip: [f32; 4],
    pub clip_radii: [f32; 4],
    pub sticky_limits: [f32; 4],     // [min_x, min_y, max_x, max_y] for GPU position: sticky
    pub base_opacity: f32,
    pub elevation_z: f32,            // Physical UI elevation for shadows / depth effects
    pub local_scale: [f32; 2],       // Used when TRANSFORM_2D is set
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MotionTrack {
    pub kind: u32,                   // Spring | MomentumScroll | CubicBezier | TextReveal | CaretBlink | FocusMorph
    pub flags: u32,
    pub start_time_s: f64,
    pub duration_s: f32,
    pub stiffness: f32,              // or friction for MomentumScroll
    pub damping: f32,
    pub rest_epsilon: f32,
    pub from: [f32; 4],
    pub to: [f32; 4],
    pub velocity: [f32; 4],
}

/// Replaces per-scroll CPU anchor relayout: 120Hz pixel-locked popovers and tooltips at 0 CPU cost.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnchorConstraint {
    pub target_spatial_id: u32,
    pub anchor_spatial_id: u32,
    pub preferred_side: u32,
    pub flags: u32,                  // AUTO_FLIP | CLAMP_VIEWPORT | WRITE_ARROW_OFFSET
    pub floating_size: [f32; 2],
    pub margin_px: f32,
    pub arrow_page_prim_ref: u32,
}

/// Replaces CPU octara-pipeline/src/paint/scrollbars.rs completely.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ScrollbarDesc {
    pub scroll_spatial_id: u32,
    pub target_page_prim_ref: u32,   // Reserved RoundedQuad slot updated procedurally in Stage 1
    pub axis: u32,                   // Vertical | Horizontal
    pub min_thumb_px: f32,
    pub content_extent: f32,
    pub viewport_extent: f32,
    pub last_active_time_s: f64,     // Drives auto-fade opacity directly on GPU
    pub track_insets: [f32; 4],
}
```

### 3.4 Parallel Text Word-Wrap, 4-Byte Code Grids & Selection Generation

```rust
/// Shaped once on E-core/CPU; re-wrapped in parallel on GPU during live resize (~20us for 200 paragraphs).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ParagraphDesc {
    pub word_offset: u32,
    pub word_count: u32,
    pub first_page_id: u32,          // First 64-prim page holding output GlyphPrims
    pub max_width_px: f32,
    pub line_height_px: f32,
    pub alignment: u32,
    pub out_height_px: f32,          // Written back to UMA for layout feedback
    pub flags: u32,
    pub origin: [f32; 2],           // Immutable inline start and first baseline
    pub reveal_track_id: u32,       // MotionTrack for the UTF-8 reveal frontier
    pub _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WordSpan {
    pub glyph_start: u32,           // Page ID * 64 + first glyph lane
    pub glyph_count: u32,
    pub advance_px: f32,
    pub trailing_ws_px: f32,
    pub flags: u32,                  // MANDATORY_BREAK | CJK_BREAKABLE | HYPHEN_OPPORTUNITY | CONTINUATION
    pub source_end: u32,             // UTF-8 endpoint for reveal
    pub origin: [f32; 2],           // Inline start and baseline from the original shaping
}

/// 4 bytes per character for monospace code views, logs, and terminals (10,000 chars = 40 KB).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CodeGridDesc {
    pub spatial_id: u32,
    pub output_page_order: u32,     // First reserved page's index in PageOrder
    pub cells_ptr: u64,              // *const u32: (glyph_id:16 | fg_palette:8 | bg_palette:8)
    pub palette_ptr: u64,            // *const [f32; 4]
    pub cols: u32,
    pub rows: u32,
    pub cell_size_px: [f32; 2],
    pub origin_px: [f32; 2],
    pub font_id: u32,
    pub font_size_px: f32,
    pub output_lane: u32,           // First reserved lane, with two primitive lanes per cell
    pub _pad: u32,
}

/// Retained selection paint and reserved output pages.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SelectionRange {
    pub paragraph_or_grid_id: u32,
    pub start_index: u32,
    pub end_index: u32,
    pub color: u32,                  // Packed RGBA8
    pub flags: u32,                  // Selection | SearchHit | SquigglyUnderline | Caret, plus code-grid bit
    pub output_page_order: u32,     // First reserved page's index in PageOrder
    pub output_lane: u32,
    pub output_capacity: u32,
}
```

Output ranges address the painter-order table so reserved pages can use any
allocator slot. A word that crosses a page boundary continues in a second span.
Selection changes update the two 32-bit endpoints in the retained descriptor,
then expansion updates the reserved highlight geometry before culling.

```rust
#[repr(C, align(16))]
pub struct PrefixListDesc {
    pub extents_ptr: u64,           // *const f32, one logical extent per row including its following gap
    pub offsets_ptr: u64,           // *mut f32, row starts and the terminal end
    pub block_totals_ptr: u64,      // *mut f32, one scratch value per 512 rows
    pub row_count: u32,
    pub block_count: u32,
    pub origin: f32,
    pub _pad: [u32; 3],
}
```

`GpuScene.prefix_lists` registers variable row extents and a logical origin.
Stage 1.5 scans the extents and writes one exclusive start per row plus a
terminal end. An empty list has just the origin as its terminal end. GPU
consumers can use the active output through `SceneRoot`. CPU consumers borrow
offsets from the newest successfully completed list generation without waiting
for an in-flight submission.

### 3.5 Compact Primitive Table (8 Built-In Kinds + 1 Generic Extension Kind)

```rust
/// 16-byte cache-line-friendly header (4 headers per 64B cache line; 64 headers = 1 KB per PrimPage).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PrimHeader {
    pub kind_and_flags: u32,         // bits 0..3: PrimKind (0..=8), bits 4..31: opaque/clip/blend/hover flags
    pub spatial_id: u32,
    pub payload_slot: u32,           // Local slot inside the page's payload slice (or extended pool)
    pub z_or_hit_id: u32,            // Relative order + optional HitTest ID
}
```

| `PrimKind` | Variant | Capabilities |
| :--- | :--- | :--- |
| `0` | `SolidOpaque` | Solid fills, opaque images, and GPU-split safe interior cores of opaque rounded cards; `blending = false`, writes `Memoryless Depth16` |
| `1` | `RoundedQuad` | Rounded rects, borders, linear/radial/conic gradients with blue-noise dithering, any Bindless texture (images/avatars/icons/`IOSurface` video as `u32 tex_handle`, **zero texture-switch batch breaks**), cursor spotlight |
| `2` | `AnalyticShadow` | 10-instruction `half` Erf analytical rounded-rect shadows (**zero shadow texture cache**, zero re-bake on animated blur radius) |
| `3` | `GlyphPrim` | Small-size text via GPU self-rasterized `R8Unorm` / emoji `BGRA8` Bindless Atlas with native `TextReveal` track support |
| `4` | `AnalyticCurve` | Large text, zoomed/rotated text, SVG icons, and arbitrary vector paths evaluated analytically from read-only `CurveBuf` via Slug quadratic Bezier banding |
| `5` | `BackdropEffect` | `mix-blend-mode`, tint overlays, and backdrop blur (small radius `<= 12px` in on-chip `[[color(0)]]`/`imageblock` Tile Shader; large radius via `MTLHeap`-aliased Dual Kawase) |
| `6` | `CodeGridOrProcedural` | 4-byte cell monospace code grids, analytical dot/grid/ruler canvases, and endpoint-linked dynamic Bezier connectors |
| `7` | `NativeCutout` | Writes `half4(0, 0, 0, 0)` and `Depth16` to punch through the primary Metal/Wayland surface for live underlying interactive native views (e.g. `WKWebView`), allowing higher-`z` UI to render cleanly above them |
| `8` | `CustomMaterialOrMesh` | Generic zero-overhead extension primitive routed by `MaterialId` / `MeshPipelineId` into registered `GpuMaterialExtension` / `GpuMeshExtension` pipelines |

---

## 4. Four-Stage Autonomous GPU-Driven Pipeline

### Stage 1 [Compute]: Motion, Hierarchical Spatial Propagation, Anchors & Scrollbars
1. **Motion Track Kernel**: Evaluates all active springs, momentum scrolls, easing curves, `TextReveal`, caret blink, and focus-ring morphing in parallel from `frame_time_s`; updates `feedback.any_track_active` via `atomic_or` so the display clock enters `0 Hz` sleep the instant all tracks settle.
2. **Level-by-Level Spatial Propagation**: Propagates `depth = 0..max_spatial_depth` (typically 4–12 lightweight barriers) into double-buffered `WorldSpatial[frame & 1]` (`world_origin`, `world_clip`, `world_opacity`, and `position: sticky` clamping).
3. **Procedural Anchors & Scrollbars**: `AnchorKernel` performs branchless viewport collision detection, edge flipping, and arrow positioning at 120 Hz with 0 CPU work; `ScrollbarKernel` generates thumb geometry and auto-fade opacity directly on GPU.
4. **Coarse Page Culling & Monotonic `z_base`**: Tests `ChunkBounds` and `PrimPageDesc.local_bounds` against the viewport, skipping offscreen pages whole and assigning monotonic global `z_base` via a single prefix sum.

### Stage 1.5 [Compute — On Demand]: Parallel Word-Wrap, Code Grids, Selections & Prefix-Sum Lists
Skipped completely (`0 us`) on steady scroll frames when dirty counts are zero and no `PreCull` extension is active:
1. **Parallel Resize Word-Wrap**: One thread / SIMD-group per dirty `ParagraphDesc` wraps hundreds of paragraphs simultaneously (~20 us), updating `GlyphPrim` `(x, y)` positions in place and writing updated heights back to UMA; monospace grids use closed-form `O(1)` math (< 0.05 ms for 1M chars).
2. **Selection / Search Highlight / Caret Generation**: Expands 8–16 byte `SelectionRange` inputs into merged multi-line rounded highlights, search hits, squiggly underlines, and carets directly on GPU.
3. **Prefix-Sum List Layout**: Computes `Y[0..=N]` positions for variable-size regular or virtualized rows. Each 128-lane block scans 512 rows. A second dispatch scans the block totals, and a third adds the block offsets to the local results.
4. **Extension Hook (`GpuComputeExtension::PreCull`)**: Invokes registered compute extensions with `(&SceneRoot, ComputeContext)` sharing the active compute encoder and residency set.

### Stage 2 [Compute]: 64-Prim Page Culling, Order-Preserving Compaction & GPU-Encoded ICB
1. **Balanced Page Dispatch (1 64-Thread Workgroup = 1 Visible `PrimPage` = 2 Apple Silicon SIMD-Groups)**:
   - 100% coalesced cache-line reads and zero warp tail latency regardless of logical chunk size.
   - Automatically emits an additional `SolidOpaque` entry for the safe interior rectangle of large opaque rounded cards (`fill.a >= 1.0 && world_opacity >= 1.0 && safe_inner_area >= 64x64`), removing CPU occlusion splitting completely.
   - Stamps `glyph_table[id].last_used_frame = frame_index` for hit glyphs to drive lock-free LRU atlas management.
2. **Lock-Free Order-Preserving Stream Compaction (Zero Sorting)**:
   - Intra-group `simd_ballot` + `simd_prefix_exclusive_sum` followed by a single-workgroup prefix sum over `GroupCounts[]` (~5 us for 65,536 primitives).
   - Scatters in one pass into both **exact Back-to-Front `VisibleAlpha[]`** and **exact Front-to-Back `VisibleOpaque[]`** (`total_opaque - 1 - out_idx`).
3. **GPU Command Generation**:
   - **Metal 3.2**: Detects contiguous runs of matching `PrimKind` / `MaterialId` via `simd_shuffle_down` and encodes `set_render_pipeline_state` + `draw_primitives` directly into an **`MTLIndirectCommandBuffer` (ICB)**. The GPU generates two ranges, one for opaque primitives and native cutouts and one for translucent primitives. The CPU executes both ranges in one render pass, setting the writable and read-only depth states on the render encoder between executions. This preserves the Apple7 hardware floor.
   - **Vulkan 1.3**: Emits compact `RunDesc[]` + `vkCmdDrawIndirectCount` (or GPU-generated commands where `VK_EXT_device_generated_commands` is available).
4. **Asynchronous GPU Picking**: When enabled, visible primitives test `pointer_px` and `atomic_max` the top-most hit into `feedback.picked_node_packed`.

### Stage 3 [Compute / Micro-Pass]: GPU Self-Rasterized Glyph Atlas & Media Prep
1. **GPU Self-Rasterized `R8Unorm` Glyph Atlas (0 misses = skipped on warm frames)**:
   - Missing small-size glyphs are collected and rasterized in parallel by a lightweight **Tile Render Pass** directly from global read-only `CurveBuf` into the global `StorageModePrivate` `R8Unorm` Glyph Atlas (preserving Apple Silicon hardware lossless compression, zero CPU `swash`, zero staging copies). Cold 10,000-char CJK pages generate glyphs in `< 0.3 ms`.
2. **Image Processing**: Mipmap generation (`generateMipmaps` / GPU Lanczos-3), premultiplication, and Display-P3 / XDR EDR color transforms run strictly on GPU.
3. **Extension Hook (`GpuComputeExtension::PreRender`)**: Invokes registered pre-render compute extensions sharing the active command buffer.

### Stage 4 [Hardware TBDR Render Pass + Tile SRAM + Mesh Shaders]
1. **Zero-DRAM Hardware Early-Z / HSR (`Depth16Unorm` + `MTLStorageMode::Memoryless`)**:
   - Depth stays 100% in on-chip Tile SRAM (**0 bytes DRAM, 0 memory bandwidth**).
   - `VisibleOpaque[]` (Front-to-Back) writes monotonic `z_order` with `blending = false` and no `discard` → Apple Silicon Hardware HSR eliminates occluded shading before fragment execution.
   - `VisibleAlpha[]` (Back-to-Front) runs read-only depth testing (`DepthWrite = false, Compare = Less`) → text, shadows, quads, and blurs behind opaque cards incur **0 fragment invocations**.
2. **Slim Specialized `half4` PSOs (2x Fragment Throughput)**:
   - Strict vertex output budgets: `SolidOpaque <= 24B`, `GlyphPrim <= 36B`, `RoundedQuad <= 48B`.
   - Vertex shaders load the primitive and its spatial state once for each vertex. Fragment shaders use packed varyings and sample texture or curve data directly, with zero scene-root, primitive, or spatial lookups per pixel.
   - Geometry/SDF math stays `float`; color, opacity, coverage, texture sampling (`texture2d<half>`), and `fragment half4` outputs use native FP16.
   - `NativeCutout` writes `half4(0, 0, 0, 0)` + `Depth16`; cursor-tracking edge highlights evaluate `SceneRoot.pointer_px` directly in fragment shaders with zero CPU repaints.
3. **On-Chip Tile SRAM Effects**:
   - `mix-blend-mode` and tint overlays use **`[[color(0)]]` Programmable Blending** (0 offscreen textures, 0 pass switches).
   - Small-radius backdrop blur (`radius <= 12px`) uses **Tile Shaders + `imageblock<T>`** within 32x32 on-chip tiles. Samples at a physical tile boundary clamp to that tile's edge.
   - Large-radius blur uses a single `MTLHeap` (`makeAliasable()`) + half/quarter-res `half4` Dual Kawase.
4. **Render Extension Hooks**:
   - `GpuMaterialExtension` dispatches natively inside the Stage 2 ICB and shares `Depth16` and Tile SRAM within the same TBDR pass.
   - `GpuMeshExtension` executes Metal 3 `[[object]]`/`[[mesh]]` (or Vulkan `VK_EXT_mesh_shader`) pipelines against the same `Depth16` buffer.
   - `GpuProfilerHook` activates hardware timestamps (`MTLCounterSampleBuffer` / `vkCmdWriteTimestamp`) and exposes `SlabStats` / `ResidencyStats` only when attached (zero overhead when absent).
5. **Zero Driver Overhead Hygiene**: Offline `.metallib` (`-O2`) + `MTLBinaryArchive`, `HazardTrackingModeUntracked` on fenced dynamic rings, and `MTLResidencySet` covering persistent allocations without per-encoder `useResource`.

---

## 5. Layer 1 CPU Control Plane, Input Consistency & Native View Airspace

### 5.1 Kernel-to-GPU Control Plane & P/E-Core Topology (Zero Mirror Trees, Zero Thread-Bridge Mutexes)
1. **Direct Single-Thread Scene Publication & Zero-Cycle Physical Fast-Lane**:
   - Abolish `NativePublication`'s `Arc<Mutex<NativePublicationState>>`, `StagedFrame`, and `Arc<NativeFrame>` middleman (left over from deleted background Metal worker threads). `NativeEngine` writes directly into the window's `GpuScene` on the main thread.
   - Pure physical ticks (momentum scroll, spring motion, `TextReveal`, caret blink) and non-crossing pointer moves (with no `on_pointer_move` handler) bypass `octara-runtime` Cycle → `Tree` → `Layout` → `Pipeline` completely, updating only `SceneRoot.frame_time_s` or `SceneRoot.pointer_px` (only waking a light Cycle when crossing virtualized prefetch margins or firing `on_scroll`).
2. **Bitwise Dirty Short-Circuiting (`SPATIAL_ONLY` & `PAINT_ONLY` In-Place Hot Patching)**:
   - `TreeDelta` aggregates a global 4-bit dirty mask (`STRUCTURE | LAYOUT | SPATIAL_ONLY | PAINT_ONLY`) from `NodeCore`'s revision counters (`layout_rev`, `paint_rev`, `style_rev`).
   - `SPATIAL_ONLY` (scroll/transform/opacity with unchanged `layout_rev`) patches `SpatialNode` / `MotionTrack` in place (16B UMA write), skipping Layout and primitive emission.
   - `PAINT_ONLY` (e.g., button hover background/border color with unchanged `layout_rev`) patches the 4-byte `color: u32` inside its existing `PrimPage` in place (`< 5 us`), skipping Taffy and page reallocation.
3. **Eliminate All Mirror Trees — Single Dense `NodeId::index()` & Direct Taffy on `NodeArena`**:
   - **`octara-tree` In-Place Hot/Cold SoA (Absorbing `FlatTree`)**: Pack frame-hot topology and layout geometry into 32B/64B arrays indexed by `NodeId::index()`. Use the same index for GPU spatial data and generation-indexed page ownership. The scene directory retains page handles through the draw fence. Keep cold metadata (a11y labels, tooltips, rare styles) in sparse side tables. Core layout columns and input geometry use direct node indexes.
   - **Direct Taffy on `NodeArena` (Deleting Mirrored `TaffyTree`)**: Implement Taffy's `LayoutPartialTree` / `TraversePartialTree` directly over `octara-tree`'s dense arrays, deleting the mirrored `TaffyTree` and `layout/kernel/sync.rs`.
   - **Single-Pass `DirtyBitmap` Emission**: Primitive emission iterates strictly over set bits in `DirtyBitmap` (never traversing clean subtrees).
4. **Purge Dead CPU-Era Kernel Modules & Collapse `octara-gpu` Middleman**:
   - Delete superseded CPU-rendering modules from `octara-kernel` (`band_atlas.rs`, `scanline.rs`, `vm_arena.rs`, `tile_mask.rs`, `ring.rs`, `block_tree.rs`).
   - Fold the thin surface/swapchain glue (~250 LOC) from `octara-gpu` directly into `octara-render-metal` and `octara-render-vulkan` (removing the redundant `octara-gpu` crate hop so `octara-host-native` talks directly to the native GPU backend).
5. **Strict Layout Containment, P-Core Parallelism & E-Core QoS Isolation**:
   - Scroll containers, fixed-size cards, and virtual rows establish hard containment boundaries so streaming text or local edits never invalidate ancestor subtrees; independent dirty subtrees lay out in parallel across P-cores.
   - The P-core main thread reuses transaction and frame scratch. Warm scroll and retained paint/spatial patches make no heap calls. Taffy relayout and Parley shaping of fresh input may allocate within the `< 1 ms` CPU P99 budget. Utility QoS workers (`QOS_CLASS_UTILITY`) handle font outline extraction, scheduled offscreen text pre-shaping, image container decoding, and AccessKit projection.

### 5.2 Zero-Stall CPU Hit-Test & AccessKit Consistency
- `WorldSpatial` and `GpuFrameFeedback` are double-buffered in UMA `StorageModeShared`.
- While the GPU executes frame `N`, CPU pointer hit-testing, AccessKit bounds reporting, and native cutout hit routing read the completed frame `N - 1` buffer lock-free (**0 GPU stalls**, 1-frame latency, pixel-exact with GPU springs, sticky headers, and flipped anchors).

### 5.3 Native View Composition (Deleting Legacy `airspace.rs` Snapshot Freezing)
1. **Media Streams (`octara-video` / `octara-camera`) → Zero Airspace**: Imported zero-copy as bi-planar `Y/CbCr` textures via `IOSurface` / `DMABUF` straight into `BindlessTextureTable`. Live 4K video naturally supports rounded clips, overlays, Tile Shader blur, and `Depth16` occlusion; when fullscreen and unoccluded, presentation automatically bypasses the GPU via hardware Display Overlay (`AVSampleBufferDisplayLayer` / Wayland hardware plane).
2. **Interactive Native Controls (`WKWebView`, Native Maps, Custom `NSView`/`UIView`) → Single-Layer Punch-Through Cutout + Transactional Sync**:
   - Windows without native controls keep their single `CAMetalLayer` strictly `opaque = true` for direct scanout.
   - Windows containing interactive native views place them beneath the primary `CAMetalLayer` (Wayland `wl_subsurface_place_below`) and switch the layer to `opaque = false`. At the native view's `z_order`, the GPU emits a `NativeCutout` primitive writing `half4(0, 0, 0, 0)` and `Depth16`, revealing the live 60/120 Hz native view underneath while higher-`z` Octara modals, tooltips, and shadows composite naturally above it (**eliminating `airspace.rs` snapshot freezing**).
   - Input pass-through queries `WorldSpatial[frame - 1]` inside `hitTest:` to forward uncovered cutout events to the native view.
   - On frames where a native view's bounds or clip change (e.g. scrolling), native layer updates are wrapped in `CATransaction` (`setDisableActions(true)`) with `presentsWithTransaction = true` (Wayland `wl_subsurface_set_sync`) for tear-free alignment, returning immediately to non-transactional low-latency presentation once stationary.
   - If real-time backdrop blur over live `WKWebView` pixels is required, attach a native `NSVisualEffectView` / `CABackdropLayer` beneath the floating surface so the OS compositor blurs it in hardware.

---

## 6. Multi-Window Architecture, Zero-Fragmentation Memory & Pull-Based Display

### 6.1 Multi-Window Topology (`GpuContext` vs `WindowGpuState`)
- **Process-Wide Shared `GpuContext` (1 per GPU Device)**: Owns `MTLDevice`/`VkDevice` + primary queue, offline PSOs + `MTLBinaryArchive`, global read-only `CurveBuf`, global `GlyphAtlas` (2D texture array), global `BindlessTextureTable`, global `MTLResidencySet`, and the shared E-core worker pool. Opening additional windows duplicates zero fonts, textures, or pipelines.
- **Per-Window `WindowGpuState`**: Owns its `CAMetalLayer`/`VkSwapchain` and independent `CAMetalDisplayLink` (supporting mixed 120 Hz internal + 60 Hz external displays), independent logical-pixel paged `GpuScene` (**dragging a window across different DPI/EDR displays updates only `SceneRoot.scale_factor` with zero scene rebuild and zero Taffy relayout**), double-buffered `WorldSpatial[2]` & `GpuFrameFeedback[2]`, window ICB, window-scoped `MTLResidencySet`, and transient `MTLHeap`. Closing a window drops all window memory atomically.

### 6.2 Lock-Free, Zero-Fragmentation, Low-VRAM GPU Memory Model
1. **Uniform 64-Prim Page Pool**: Every `PrimPage` holds exactly 64 primitives (`1 KB` headers + `2 KB` payloads), guaranteeing mathematically zero external fragmentation and `O(1)` allocation/free. Growing a streaming message beyond 64 primitives simply allocates a new page and appends its ID to `PageOrder[]` with zero copying of existing primitives.
2. **Tiered `1:2` Hardware-Page-Aligned Segments & UMA Zero Shadow Copy**: Because every 64-prim page consumes `1 KB` headers + `2 KB` payloads (an exact **`1:2` byte ratio**), equal-sized header/payload segments waste 50% of every header buffer. Instead, segments allocate a single combined buffer sub-sliced at exact `16 KB` ARM64 page boundaries in a `1:2` ratio:
   - **Segment 0**: **`48 KB`** (`16 KB` headers + `32 KB` payloads = `1 + 2` ARM64 pages, **0 bytes OS page waste**, **16 pages / `1,024` prims** — ideal for tooltips, menus, dialogs, and small windows);
   - **Segment 1**: **`192 KB`** (`64 KB` + `128 KB` = 64 pages / `4,096` prims; cumulative `240 KB` covers ~90% of full desktop windows);
   - **Segment 2**: **`768 KB`** (`256 KB` + `512 KB` = 256 pages / `16,384` prims; cumulative `~1 MB`);
   - **Segments 3..15**: **`3 MB` each** (`1 MB` + `2 MB` = 1,024 pages / `65,536` prims per segment, zero buffer copy, zero GPU stall, zero handle invalidation).
   On UMA Apple Silicon, dirty pages write directly into `StorageModeShared` `MTLBuffer`s without a duplicate CPU `Box<[_]>` shadow copy; trailing idle segments return to the OS after their GPU fence retires.
3. **Cache-Line Power-of-Two Alignment & `f16` Packing**:
   - Every hot GPU array stride MUST be a power of two (**`16B`, `32B`, or `64B`**) — never `48B` (which straddles 64B/128B cache lines on every third element) and never unaligned sizes (`20B`/`28B`); fields inside every `#[repr(C)]` struct are ordered strictly by descending alignment (`u64/f64 → [f32; 4] → u32/f32 → u16/f16 → u8`) to eliminate hidden padding holes.
   - Positions and dimensions (`rect`, `world_origin`, `world_clip`) ALWAYS remain `f32` (never `f16`, avoiding precision loss above 2048 px on 4K/5K displays and long scroll views). Visual parameters (`radius`, `border`, `sigma`, `spread`, `opacity`, `elevation_z`, gradient angles) pack as **`f16` (`half`)** inside the fixed 32-byte `PrimPayload`, enabling 4 independent corner radii or border colors without expanding payload size; sRGB colors stay `u32` (4B) and HDR/EDR colors use `[f16; 4]` (8B) or `RGB10A2` (4B).
   - `SpatialNode` splits into a **64-byte hot table** (parent, depth/flags, track, origin, scroll, clip, `f16` opacity/elevation, `extra_id`) and a sparse **cold `SpatialExtra` table** (allocated only when rounded clip radii, sticky limits, or 2D transforms are present), doubling Stage 1 L1 cache density.
4. **Eliminating 16 KB Physical Page Waste & Lazy Transient Heaps**:
   - On ARM64 Apple Silicon (16 KB OS page size), standalone small `MTLTexture` allocations waste 16–64 KB each. Small icons and avatars (`<= 128x128`) suballocate inside a shared `MTLHeap` or `2048x2048` 2D Texture Array (10–30x lower physical VRAM).
   - Each window's transient `MTLHeap` (for large-radius Dual Kawase blur via `makeAliasable()`) is **lazily allocated** only when a window actually uses an offscreen effect, reducing idle small-window resident VRAM from ~20 MB to **`< 1.5 MB`**.
   - Large static images/wallpapers optionally support hardware-decoded **ASTC** (`ASTC_4x4_sRGB` / `ASTC_6x6_sRGB`, 4–9x lower VRAM at zero ALU decode cost).
5. **Epoch-Delayed Lock-Free Reclamation & Purgeable Background Caches**:
   - Freed pages enter `retire_queue` tagged with `submitted_epoch` (`MTLSharedEvent` / Vulkan Timeline Semaphore) and recycle lock-free once `completed_epoch` advances.
   - Global `GlyphAtlas` (`2048x2048 R8Unorm` 2D texture array, 1 slice = 4 MB initial, up to 4 slices = 16 MB) stamps `last_used_frame` in Stage 2 and recycles oldest slots past `completed_epoch` above 90% occupancy.
   - On window minimization, backgrounding, or OS `MemoryPressure`, rebuildable GPU caches (`GlyphAtlas`, transient `MTLHeap`, thumbnails) transition to **`MTLPurgeableState::Volatile`** so macOS/iOS can reclaim physical pages zero-copy without Jetsam kills, rebuilding on GPU in `< 0.3 ms` if purged.

#### Universal vs Platform-Specific Memory Abstraction
To capture maximum VRAM efficiency across all targets without leaking platform concepts into `octara-render`:

- **Shared native layer (`octara-render` across Apple, Linux, Windows, and Android)**:
  - Power-of-two hot ABI strides (`16B`/`32B`/`64B`), descending field alignment, `f16` visual packing (keeping `f32` positions), and `SpatialNode` hot/cold splitting improve 64B/128B cache-line density and 128-bit vector loads on every modern GPU.
  - Tiered `1:2` hardware-page-aligned 64-prim segments (`48 KB → 192 KB → 768 KB → 3 MB`, starting at `16 KB` headers + `32 KB` payloads = `1,024` prims) and epoch reclamation minimize the memory needed by small windows.
  - Packing glyphs and small icons or avatars into shared allocations reduces per-texture OS page waste and Vulkan allocation counts.
- **Platform-Specific Layer (confined inside each backend's thin memory strategy)**:
  - **Apple (Metal — UMA + TBDR)**: Direct UMA writes (zero CPU shadow copy), `MTLStorageMode::Memoryless` depth/tile attachments, lazy `MTLHeap` + `makeAliasable()`, `MTLPurgeableState::Volatile`, and hardware ASTC.
  - **Android (Vulkan 1.3 — UMA + TBDR)**: `VK_MEMORY_PROPERTY_LAZILY_ALLOCATED_BIT` + `TRANSIENT_ATTACHMENT` (0-RAM depth), direct UMA `HOST_VISIBLE | DEVICE_LOCAL` writes, `VkDeviceMemory` aliasing, hardware ASTC, and `onTrimMemory` transient eviction.
  - **Linux / Windows Desktop (Vulkan 1.3 — Discrete VRAM / ReBAR)**: Direct dirty-page writes when Resizable BAR (`DEVICE_LOCAL | HOST_VISIBLE`) is exposed, otherwise a tiny persistent dirty-page staging ring (3 KB per dirty page, never full-scene upload); large-block `VkDeviceMemory` suballocation (avoiding WDDM/driver allocation count caps) + `VkDeviceMemory` aliasing; hardware BC7/BC4 for large static images.
  - **Web (WebGPU — Sandboxed IPC)**: The browser host applies the same budgeting principles to its independent direct `web-sys` WebGPU renderer: small initial buffers (`48 KB`), discarded `depth16unorm` storage, packed small assets, and releasing transient textures on `visibilitychange: hidden`.

### 6.3 Pull-Based Display Engine
- **Apple**: `CAMetalDisplayLink` (`preferredFrameLatency = 1.0`) is the sole frame clock. Pending scanout frames stay strictly `<= 1` (target Motion-to-Photon `<= 1 VSync`). When `feedback.any_track_active == 0` and no dirty commits arrive, the clock pauses immediately for **0 Hz zero-wakeup idle**.
- **Linux**: Wayland `wp_presentation` + `wl_surface.frame` pull loop.

### 6.4 Metal 4 Primary Submission Shell with Metal 3.2 Baseline (Zero Engine Fork)
Because Octara's Metal 3.2 architecture (`SceneRootPush` 8-byte root pointer, 64-bit `MTLBuffer.gpuAddress`, `MTLResidencySet`, `HazardTrackingModeUntracked`, `Memoryless Depth16`, GPU-encoded ICB, and `CAMetalDisplayLink`) is a strict subset of Metal 4, supporting Metal 4 requires **zero shader duplication and zero architectural divergence**:
- **100% Shared**: `octara-render` ABI, Uniform 64-Prim Page Pool, offline `.metallib` shaders, `BindlessTextureTable`, `GlyphAtlas`, `CurveBuf`, `MTLResidencySet`, `IOSurface` import, and `CAMetalDisplayLink`.
- **Thin Submission Shell (`SubmitBackend::{Metal4, Metal3}`, ~250 LOC in `octara-render-metal`)**, selected once at `GpuContext::new`:
  - **`SubmitBackend::Metal4` (preferred on macOS 26+ / iOS 26+)**: Uses `MTL4CommandQueue`, per-frame persistent `MTL4CommandAllocator` (`reset()` on fence completion for zero driver heap allocations and zero Objective-C retain/release), `MTL4ArgumentTable`, unified `MTL4ComputeCommandEncoder` (combining Stage 1/1.5/2 Compute, feedback clears, texture copies, and mipmaps in one encoder with explicit `barrier`s), `MTL4RenderCommandEncoder` executing the identical GPU-encoded ICB, and explicit `MTLSharedEvent` synchronization.
  - **`SubmitBackend::Metal3` (baseline on macOS 15.4+ / iOS 18.4+)**: Uses `MTLCommandQueue`, `MTLCommandBuffer`, and standard Compute/Blit/Render encoders driving the exact same `.metallib` and ICB.
- On macOS 26+ hosts, automated tests execute the same offscreen GPU parity suite against **both** `SubmitBackend::Metal4` and `SubmitBackend::Metal3` to guarantee bit-identical output.

---

## 7. Public GPU Extension Contracts (`octara-render`)

All extension contracts are general-purpose, zero-copy public APIs designed for any crate or custom rendering workload:

1. **`GPU_SCENE_ABI_VERSION: u64`**: Compile-time layout hash validated when registering precompiled `.metallib` / SPIR-V shaders.
2. **`GpuBufferHandle` & `BindlessTextureHandle`**: Managed UMA/private buffer and global texture-slot handles tracked automatically by `MTLResidencySet` and epoch reclamation.
3. **`GpuComputeExtension`**: Hooks `ComputePhase::PreCull` (Stage 1.5) or `ComputePhase::PreRender` (Stage 3), receiving `SceneRoot` and the active compute encoder with zero extra submissions.
4. **`GpuMaterialExtension`**: Registers precompiled Fragment / Tile Shader PSOs keyed by `MaterialId` (supporting `[[color(0)]]` and `imageblock`), dispatched natively inside Stage 2 ICB and Stage 4's single TBDR pass.
5. **`GpuMeshExtension`**: Registers precompiled Metal 3 / Vulkan Mesh Shader pipelines participating in Stage 4's `Memoryless Depth16` depth buffer.
6. **`GpuProfilerHook`**: Optional instrumentation hook that enables `MTLCounterSampleBuffer` / `vkCmdWriteTimestamp` stage profiling and exposes `SlabStats` / `ResidencyStats` only when attached.

---

## 8. Phased Zero-Legacy Rollout Roadmap

| Phase | Deliverables | Deleted Legacy Code | Verification Gates |
| :--- | :--- | :--- | :--- |
| **Phase 1: Hardware Floor, `GpuScene` ABI, Bindless & `Memoryless Depth16`** | Enforce Apple7+ macOS 15.4+ / Vulkan 1.3 floor; reshape `octara-render` into `#[repr(C)]` ABI + Uniform 64-Prim Page Pool + generic extension contracts; implement shared `GpuContext` / per-window `WindowGpuState`, Bindless textures, `MTLResidencySet`, `Memoryless Depth16` Early-Z/HSR, analytic Erf shadows, `NativeCutout`, Pull-Based `CAMetalDisplayLink`; remove `CpuRenderer` | `octara-render/src/{cpu,plan,shape,paths,glyphs,optimizations,image_mips}.rs`, `airspace.rs`, 9-slice shadow cache, `CADisplayLink`/`CVDisplayLink`, Intel Mac / `StorageModeManaged` paths | Smooth-scroll GPU P50 `< 0.5 ms`; 100 distinct textures in 1 draw call; real-GPU offscreen parity 100% green |
| **Phase 2: Autonomous Compute, Order-Preserving Compaction, ICB & Vulkan 1.3 Parity** | `octara-pipeline` writes dirty 64-prim pages directly; ship Metal 3.2 Stage 1 (double-buffered `WorldSpatial`, anchors, scrollbars, idle check), Stage 1.5 (parallel resize word-wrap, selections), and Stage 2 (64-thread page culling, compaction, GPU-encoded ICB); ship isomorphic Vulkan 1.3 backend + `lavapipe` CI | `octara_model::paint::{Item, PaintChunk, FrameScene}`, `PaintNode`/`PaintScene`, `scrollbars.rs`, legacy `octara-render-vulkan`, CPU per-frame streaming & occlusion splitting | CPU encode `< 0.1 ms` (`O(1)` across 1k vs 20k prims); 200-paragraph live resize wrap `< 0.1 ms`; Metal & Vulkan `lavapipe` parity green |
| **Phase 3: GPU Self-Rasterized Text/Vectors & Tile Shader Optical Effects** | Ship Stage 3 GPU self-rasterized `R8Unorm` Glyph Atlas (+ LRU eviction), Slug quadratic Bezier curves for large text/SVG/paths, GPU mipmaps/P3 transforms; ship `[[color(0)]]` & `imageblock` Tile Shaders, `IOSurface`/`DMABUF` zero-copy import, and end-to-end tests for all 4 public GPU extension contracts | Render-path CPU `swash`/`zeno` rasterization, offscreen passes for tint/small-radius blur | Cold 10k-char CJK glyph generation `< 0.5 ms`; zero glyph upload hitches during resize/zoom; public extension examples verified |
| **Phase 4: Layer 1 CPU Control-Plane Reduction** | In-place Hot/Cold SoA `octara-tree` absorbing `FlatTree`; strict layout containment and parallel independent subtree layout; utility QoS for outline extraction, offscreen pre-shaping, decoding, and AccessKit; persistent transaction and frame scratch | `octara-pipeline/src/flat_tree/*`, hot-path `HashMap` lookups | Streaming token append and live resize CPU P99 `< 1 ms`; zero allocations on warmed scroll and retained paint/spatial patches |
| **Phase 5: Metal 4 Primary Submission Shell (Metal 3.2 Baseline)** | Extract thin `SubmitBackend::{Metal4, Metal3}` (~250 LOC) inside `octara-render-metal`: `MTL4CommandQueue`, persistent `MTL4CommandAllocator`, `MTL4ArgumentTable`, unified `MTL4ComputeCommandEncoder` (Compute + Blit/Mipmap), `MTL4RenderCommandEncoder`, explicit `MTLSharedEvent` barriers — 100% shared `.metallib` and ABI | Manual `pin_scene` retention overhead & split Compute/Blit encoder churn on macOS 26+ / iOS 26+ | Bit-identical offscreen GPU parity across both `Metal4` and `Metal3` shells on macOS 26+; 0 driver heap allocs in `MTL4CommandAllocator` steady state |
