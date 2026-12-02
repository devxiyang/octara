//! Memory layout shared by native GPU engines.

use bytemuck::{Pod, Zeroable};

pub const PRIMS_PER_PAGE: usize = 64;
pub const SEGMENT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_SEGMENTS: usize = 16;
pub const PAGES_PER_SEGMENT: usize = SEGMENT_BYTES / (PRIMS_PER_PAGE * size_of::<PrimPayload>());

pub const PRIM_LINEAR_GRADIENT: u32 = 1 << 4;
pub const PRIM_SQUIGGLY_UNDERLINE: u32 = 1 << 6;
pub const PRIM_TEXT_REVEAL: u32 = 1 << 7;
pub const PRIM_TEXT_REVEAL_SHIFT: u32 = 8;
pub const PRIM_GLYPH_ORIGIN_CACHED: u32 = 1 << 28;
pub const PRIM_SCROLLBAR_ALPHA_CACHED: u32 = 1 << 29;
pub const GRADIENT_STOP_START_SHIFT: u32 = 8;
pub const GRADIENT_STOP_END_SHIFT: u32 = 18;
pub const GRADIENT_STOP_MASK: u32 = 1023;

pub const NO_TEXTURE: u32 = u32::MAX;
pub const NO_SPATIAL_NODE: u32 = u32::MAX;
pub const NO_TRACK: u32 = u32::MAX;

pub const SCENE_PICKING: u32 = 1;
pub const SCENE_EDR: u32 = 2;
pub const SCENE_HAS_NATIVE_CUTOUT: u32 = 4;
pub const SCENE_PROFILER_ACTIVE: u32 = 8;

pub const SPATIAL_HAS_CLIP: u16 = 1;
pub const SPATIAL_ROUNDED_CLIP: u16 = 2;
pub const SPATIAL_STICKY: u16 = 4;
pub const SPATIAL_TRANSFORM_2D: u16 = 8;
pub const SPATIAL_ANCHORED: u16 = 16;
pub const SPATIAL_SCROLL: u16 = 32;

pub const WORLD_VISIBLE: u32 = 1;
pub const WORLD_CLIPPED_OUT: u32 = 2;
pub const WORLD_ANCHOR_FLIPPED: u32 = 4;
pub const WORLD_ANCHOR_ADJUSTED: u32 = 8;

pub const PAGE_DYNAMIC_GEOMETRY: u32 = 1;
pub const PREFIX_SCAN_THREADS: u32 = 128;
pub const PREFIX_SCAN_BLOCK_ROWS: u32 = 512;

pub const MOTION_SPRING: u32 = 0;
pub const MOTION_MOMENTUM: u32 = 1;
pub const MOTION_CUBIC_BEZIER: u32 = 2;
pub const MOTION_TEXT_REVEAL: u32 = 3;
pub const MOTION_CARET_BLINK: u32 = 4;
pub const MOTION_FOCUS_MORPH: u32 = 5;
pub const MOTION_REVEAL_FADE: u32 = 1;

pub const ANCHOR_TOP: u32 = 0;
pub const ANCHOR_RIGHT: u32 = 1;
pub const ANCHOR_BOTTOM: u32 = 2;
pub const ANCHOR_LEFT: u32 = 3;
pub const ANCHOR_AUTO_FLIP: u32 = 1;
pub const ANCHOR_CLAMP_VIEWPORT: u32 = 2;
pub const ANCHOR_WRITE_ARROW_OFFSET: u32 = 4;

pub const SCROLLBAR_VERTICAL: u32 = 0;
pub const SCROLLBAR_HORIZONTAL: u32 = 1;
pub const SCROLLBAR_ENGAGED: u32 = 1 << 8;

pub const WORD_MANDATORY_BREAK: u32 = 1;
pub const WORD_CJK_BREAKABLE: u32 = 2;
pub const WORD_HYPHEN_OPPORTUNITY: u32 = 4;
pub const WORD_CONTINUATION: u32 = 8;

pub const PARAGRAPH_START: u32 = 0;
pub const PARAGRAPH_CENTER: u32 = 1;
pub const PARAGRAPH_END: u32 = 2;
pub const PARAGRAPH_JUSTIFY: u32 = 3;
pub const PARAGRAPH_REFLOW: u32 = 1;

pub const SELECTION_HIGHLIGHT: u32 = 0;
pub const SELECTION_SEARCH_HIT: u32 = 1;
pub const SELECTION_SQUIGGLE: u32 = 2;
pub const SELECTION_CARET: u32 = 3;
pub const SELECTION_CODE_GRID: u32 = 4;

/// Passed to every shader stage as an 8-byte push constant / setBytes payload.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct SceneRootPush {
    pub scene_root_ptr: u64,
}

/// GPU addresses for independently allocated header and payload segments.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct SegmentTable {
    pub header_segments: [u64; 16],
    pub payload_segments: [u64; 16],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct SceneRoot {
    pub segment_table_ptr: u64,
    pub page_descs_ptr: u64,
    pub page_order_ptr: u64,
    pub chunk_bounds_ptr: u64,
    pub spatial_nodes_ptr: u64,
    pub tracks_ptr: u64,
    pub anchors_ptr: u64,
    pub scrollbars_ptr: u64,
    pub paragraphs_ptr: u64,
    pub word_spans_ptr: u64,
    pub code_grids_ptr: u64,
    pub selections_ptr: u64,
    pub world_spatial_ptr: u64,
    /// Address of the shared CurveTable.
    pub curve_bands_ptr: u64,
    pub glyph_table_ptr: u64,
    pub bindless_textures_ptr: u64,
    pub visible_opaque_ptr: u64,
    pub visible_alpha_ptr: u64,
    pub frame_feedback_ptr: u64,

    pub frame_time_s: f64,
    pub frame_index: u64,
    pub viewport_px: [f32; 2],
    pub inv_viewport_px: [f32; 2],
    pub pointer_px: [f32; 2],
    pub scale_factor: f32,
    pub focused_spatial_id: u32,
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
    pub flags: u32,
    pub code_grid_count: u32,
    pub track_values_ptr: u64,
    pub prefix_lists_ptr: u64,
    pub prefix_list_count: u32,
    pub _pad: u32,
}

/// Double-buffered in StorageModeShared (UMA) / Host-Visible Coherent memory.
/// CPU reads slot [(frame - 1) & 1] lock-free for Hit-Test, AccessKit geometry,
/// and native cutout hit routing without ever waiting on the active GPU frame.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct WorldSpatial {
    pub world_origin: [f32; 2],
    pub world_scale: [f32; 2],
    pub world_clip: [f32; 4],
    pub clip_radii: [f32; 4],
    pub world_opacity: f32,
    pub flags: u32,
    /// World-space displacement applied by the anchor solver.
    pub anchor_shift: [f32; 2],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuFrameFeedback {
    pub any_track_active: u32,
    pub picked_node_packed: u32,
    pub visible_opaque_count: u32,
    pub visible_alpha_count: u32,
    pub glyph_miss_count: u32,
    pub scene_primitive_count: u32,
    pub indirect_draw_count: u32,
    pub _pad: u32,
}

/// Uniform 64-primitive page: mathematically zero external fragmentation and
/// exact 1:1 alignment with 64-thread GPU workgroups (2 x 32-lane SIMD-groups).
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct PrimPageDesc {
    pub spatial_id: u32,
    pub chunk_id: u32,
    pub segment_and_count: u32,
    pub page_in_segment: u32,
    pub payload_page_slot: u32,
    pub z_base: u32,
    pub flags: u32,
    pub _pad: u32,
    pub local_bounds: [f32; 4],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ChunkBounds {
    pub spatial_id: u32,
    pub flags: u32,
    pub _pad: [u32; 2],
    pub local_bounds: [f32; 4],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct SpatialNode {
    pub parent: u32,
    pub depth: u16,
    pub flags: u16,
    pub track_offset_id: u32,
    pub track_opacity_id: u32,
    pub local_origin: [f32; 2],
    pub local_scroll: [f32; 2],
    pub local_clip: [f32; 4],
    pub clip_radii: [f32; 4],
    pub sticky_limits: [f32; 4],
    pub base_opacity: f32,
    pub elevation_z: f32,
    /// Parent-relative scale when `SPATIAL_TRANSFORM_2D` is set.
    pub local_scale: [f32; 2],
}

impl Default for SpatialNode {
    fn default() -> Self {
        Self {
            parent: NO_SPATIAL_NODE,
            track_offset_id: NO_TRACK,
            track_opacity_id: NO_TRACK,
            base_opacity: 1.0,
            local_scale: [1.0; 2],
            ..Self::zeroed()
        }
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct MotionTrack {
    pub kind: u32,
    pub flags: u32,
    pub start_time_s: f64,
    pub duration_s: f32,
    pub stiffness: f32,
    pub damping: f32,
    pub rest_epsilon: f32,
    pub from: [f32; 4],
    pub to: [f32; 4],
    pub velocity: [f32; 4],
}

/// Replaces per-scroll CPU anchor relayout: 120Hz pixel-locked popovers and tooltips at 0 CPU cost.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct AnchorConstraint {
    pub target_spatial_id: u32,
    pub anchor_spatial_id: u32,
    pub preferred_side: u32,
    pub flags: u32,
    pub floating_size: [f32; 2],
    pub margin_px: f32,
    pub arrow_page_prim_ref: u32,
}

/// A GPU-positioned, fading scrollbar thumb.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ScrollbarDesc {
    pub scroll_spatial_id: u32,
    pub target_page_prim_ref: u32,
    pub axis: u32,
    pub min_thumb_px: f32,
    pub content_extent: f32,
    pub viewport_extent: f32,
    pub last_active_time_s: f64,
    pub track_insets: [f32; 4],
}

/// Shaped once on E-core/CPU; re-wrapped in parallel on GPU during live resize (~20us for 200 paragraphs).
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct ParagraphDesc {
    pub word_offset: u32,
    pub word_count: u32,
    pub first_page_id: u32,
    pub max_width_px: f32,
    pub line_height_px: f32,
    pub alignment: u32,
    pub out_height_px: f32,
    pub flags: u32,
    /// Immutable inline start and first baseline in the owning spatial node.
    pub origin: [f32; 2],
    pub reveal_track_id: u32,
    pub _pad: u32,
}

impl Default for ParagraphDesc {
    fn default() -> Self {
        Self { reveal_track_id: NO_TRACK, ..Self::zeroed() }
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct WordSpan {
    /// Page ID multiplied by 64, plus the first glyph lane. A span fits one page.
    pub glyph_start: u32,
    pub glyph_count: u32,
    pub advance_px: f32,
    pub trailing_ws_px: f32,
    pub flags: u32,
    /// Source UTF-8 byte endpoint of the glyph cluster.
    pub source_end: u32,
    /// Inline start and baseline in the originally shaped layout.
    pub origin: [f32; 2],
}

/// 4 bytes per character for monospace code views, logs, and terminals (10,000 chars = 40 KB).
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct CodeGridDesc {
    pub spatial_id: u32,
    /// Painter-order index of the first reserved page. Each cell owns two lanes.
    pub output_page_order: u32,
    pub cells_ptr: u64,
    pub palette_ptr: u64,
    pub cols: u32,
    pub rows: u32,
    pub cell_size_px: [f32; 2],
    pub origin_px: [f32; 2],
    pub font_id: u32,
    pub font_size_px: f32,
    pub output_lane: u32,
    pub _pad: u32,
}

/// Retained selection paint and its reserved pages. Updates write the two range endpoints.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct SelectionRange {
    pub paragraph_or_grid_id: u32,
    pub start_index: u32,
    pub end_index: u32,
    pub color: u32,
    pub flags: u32,
    /// Painter-order index of the first reserved page.
    pub output_page_order: u32,
    pub output_lane: u32,
    pub output_capacity: u32,
}

/// Variable-size list rows in logical pixels, scanned by Stage 1.5.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct PrefixListDesc {
    pub extents_ptr: u64,
    /// The row start positions followed by the end of the final row.
    pub offsets_ptr: u64,
    /// Scratch storage for one total per block of `PREFIX_SCAN_BLOCK_ROWS` rows.
    pub block_totals_ptr: u64,
    pub row_count: u32,
    pub block_count: u32,
    pub origin: f32,
    pub _pad: [u32; 3],
}

/// 16-byte cache-line-friendly header (4 headers per 64B cache line; 64 headers = 1 KB per PrimPage).
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct PrimHeader {
    pub kind_and_flags: u32,
    pub spatial_id: u32,
    pub payload_slot: u32,
    pub z_or_hit_id: u32,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrimKind {
    SolidOpaque = 0,
    RoundedQuad = 1,
    AnalyticShadow = 2,
    GlyphPrim = 3,
    AnalyticCurve = 4,
    BackdropEffect = 5,
    CodeGridOrProcedural = 6,
    NativeCutout = 7,
    CustomMaterialOrMesh = 8,
}

impl PrimHeader {
    pub const fn new(kind: PrimKind, flags: u32, spatial_id: u32, z_or_hit_id: u32) -> Self {
        Self { kind_and_flags: (flags & !0xf) | kind as u32, spatial_id, payload_slot: 0, z_or_hit_id }
    }

    pub const fn kind(self) -> Option<PrimKind> {
        Some(match self.kind_and_flags & 0xf {
            0 => PrimKind::SolidOpaque,
            1 => PrimKind::RoundedQuad,
            2 => PrimKind::AnalyticShadow,
            3 => PrimKind::GlyphPrim,
            4 => PrimKind::AnalyticCurve,
            5 => PrimKind::BackdropEffect,
            6 => PrimKind::CodeGridOrProcedural,
            7 => PrimKind::NativeCutout,
            8 => PrimKind::CustomMaterialOrMesh,
            _ => return None,
        })
    }
}

impl PrimPageDesc {
    pub const fn primitive_count(self) -> usize {
        (self.segment_and_count & 0xff) as usize
    }

    pub const fn segment_index(self) -> usize {
        ((self.segment_and_count >> 8) & 0xff) as usize
    }
}

/// One fixed-size primitive payload in a GPU segment.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct PrimPayload {
    pub words: [u32; 8],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct SolidPayload {
    pub rect: [f32; 4],
    pub color: u32,
    pub texture: u32,
    pub _pad: [u32; 2],
}

impl Default for SolidPayload {
    fn default() -> Self {
        Self { rect: [0.0; 4], color: 0, texture: NO_TEXTURE, _pad: [0; 2] }
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct QuadPayload {
    pub rect: [f32; 4],
    pub color: u32,
    pub texture: u32,
    pub radius: f32,
    pub border: f32,
}

impl Default for QuadPayload {
    fn default() -> Self {
        Self { rect: [0.0; 4], color: 0, texture: NO_TEXTURE, radius: 0.0, border: 0.0 }
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ShadowPayload {
    pub rect: [f32; 4],
    pub color: u32,
    pub radius: f32,
    pub sigma: f32,
    pub spread: f32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GlyphPayload {
    pub rect: [f32; 4],
    pub color: u32,
    pub glyph_id: u32,
    pub font_id: u32,
    pub font_size: f32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct CutoutPayload {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct CurvePayload {
    pub rect: [f32; 4],
    pub color: u32,
    pub first_band: u32,
    pub band_count: u32,
    pub flags: u32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct BackdropPayload {
    pub rect: [f32; 4],
    pub color: u32,
    pub radius: f32,
    pub operation: u32,
    pub flags: u32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ProceduralPayload {
    pub rect: [f32; 4],
    pub procedure: u32,
    pub parameters: u32,
    pub _pad: [u32; 2],
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ExtensionPayload {
    pub rect: [f32; 4],
    pub pipeline_id: u32,
    pub flags: u32,
    pub parameters_ptr: u64,
}

macro_rules! primitive_payloads {
    ($($ty:ty),* $(,)?) => {$(
        impl From<$ty> for PrimPayload {
            fn from(payload: $ty) -> Self {
                bytemuck::cast(payload)
            }
        }

        impl From<PrimPayload> for $ty {
            fn from(payload: PrimPayload) -> Self {
                bytemuck::cast(payload)
            }
        }
    )*};
}

primitive_payloads!(
    SolidPayload,
    QuadPayload,
    ShadowPayload,
    GlyphPayload,
    CutoutPayload,
    CurvePayload,
    BackdropPayload,
    ProceduralPayload,
    ExtensionPayload,
);

include!(concat!(env!("OUT_DIR"), "/gpu_scene_abi_layout.rs"));

pub const ABI_METAL_HEADER: &str = include_str!(concat!(env!("OUT_DIR"), "/gpu_scene_abi.metal.h"));
pub const ABI_GLSL_HEADER: &str = include_str!(concat!(env!("OUT_DIR"), "/gpu_scene_abi.glsl"));

/// A quadratic in path-local coordinates.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct QuadraticBezier {
    pub start: [f32; 2],
    pub control: [f32; 2],
    pub end: [f32; 2],
    pub _pad: [u32; 2],
}

/// Curve references for one constant-width interval on the selected axis.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct CurveBand {
    pub first_index: u32,
    pub index_count: u32,
    pub axis: u32,
    pub _pad: u32,
    pub interval: [f32; 2],
    pub _tail: [u32; 2],
}

/// GPU addresses of the three streams shared by outlines and vector paths.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct CurveTable {
    pub bands_ptr: u64,
    pub curves_ptr: u64,
    pub indices_ptr: u64,
    pub _pad: u64,
}
