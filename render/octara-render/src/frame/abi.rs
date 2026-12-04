//! Plain data shared by the CPU frame writer and native graphics backends.

use bytemuck::{Pod, Zeroable};

pub const CLIP_ROOT: u32 = u32::MAX;
pub const CLIP_X_ONLY: u32 = 1;
pub const CLIP_Y_ONLY: u32 = 2;
pub const CLIP_FEATHER_TOP: u32 = 4;
pub const CLIP_FEATHER_BOTTOM: u32 = 8;
pub const CLIP_FEATHER_LEFT: u32 = 16;
pub const CLIP_FEATHER_RIGHT: u32 = 32;
pub const CLIP_FEATHER_WIDTH: u32 = 12;
pub const NO_PARAM: u32 = u32::MAX;
pub const QUAD_GRADIENT: u32 = 1;
pub const QUAD_SHADOW: u32 = 2;
pub const GRADIENT_LINEAR: u32 = 0;
pub const GRADIENT_RADIAL: u32 = 1;
pub const GRADIENT_SPACE_LINEAR: u32 = 0;
pub const GRADIENT_SPACE_OKLAB: u32 = 1;
pub const GRADIENT_SPACE_OKLCH: u32 = 2;
pub const GLYPH_STEM_DARKEN: u32 = 1;
pub const IMAGE_COLOR_GLYPH: u32 = 1;
pub const CURVE_TEXT_STEM_DARKEN: u32 = 2;
pub const TEXT_PPEM_SHIFT: u32 = 8;

/// Encodes physical ppem in the upper bits of the text draw flags.
pub fn text_ppem_flags(ppem: f32) -> u32 {
    ((ppem.clamp(0.0, 42.0) * 256.0).round() as u32) << TEXT_PPEM_SHIFT
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameStream {
    Transform = 0,
    ClipNode = 1,
    ClipShape = 2,
    Draw = 3,
    Gradient = 4,
    GradientStop = 5,
    Shadow = 6,
    VideoColor = 7,
    QuadraticBezier = 8,
    CurveBand = 9,
    CurveIndex = 10,
}

impl FrameStream {
    pub const COUNT: usize = 11;
    pub const ALL: [Self; Self::COUNT] = [
        Self::Transform,
        Self::ClipNode,
        Self::ClipShape,
        Self::Draw,
        Self::Gradient,
        Self::GradientStop,
        Self::Shadow,
        Self::VideoColor,
        Self::QuadraticBezier,
        Self::CurveBand,
        Self::CurveIndex,
    ];

    pub const fn stride(self) -> u32 {
        (match self {
            Self::Transform => size_of::<Transform2D>(),
            Self::ClipNode => size_of::<ClipNode>(),
            Self::ClipShape => size_of::<ClipShape>(),
            Self::Draw => size_of::<DrawItem>(),
            Self::Gradient => size_of::<GradientParam>(),
            Self::GradientStop => size_of::<GradientStop>(),
            Self::Shadow => size_of::<ShadowParam>(),
            Self::VideoColor => size_of::<VideoColorParam>(),
            Self::QuadraticBezier => size_of::<QuadraticBezier>(),
            Self::CurveBand => size_of::<CurveBand>(),
            Self::CurveIndex => size_of::<u32>(),
        }) as u32
    }
}

/// Counts and canonical staging byte offsets indexed by `FrameStream`.
/// Every stream begins on a 16-byte boundary, independent of physical storage.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct FrameHeader {
    pub counts: [u32; 11],
    pub offsets: [u32; 11],
    pub viewport_px: [f32; 2],
    pub scale: f32,
    /// Perceptual compensation for flagged text, from raw coverage (0) to strong (2).
    pub text_contrast: f32,
    pub _pad: [u32; 2],
}

impl Default for FrameHeader {
    fn default() -> Self {
        Self { text_contrast: 1.0, ..Self::zeroed() }
    }
}

/// Local-to-target transform and node opacity.
/// Maps (x, y) to (m[0]*x + m[2]*y + m[4], m[1]*x + m[3]*y + m[5]).
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Transform2D {
    pub m: [f32; 6],
    pub opacity: f32,
    pub _pad: u32,
}

impl Transform2D {
    pub const IDENTITY: Self = Self { m: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], opacity: 1.0, _pad: 0 };

    pub fn is_invertible(&self) -> bool {
        let [xx, yx, xy, yy, _, _] = self.m.map(f64::from);
        self.m.into_iter().all(f32::is_finite) && (xx * yy - xy * yx).abs() >= 1e-12
    }
}

impl Default for Transform2D {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// A clip link whose parent is `CLIP_ROOT` or an earlier entry in the clip stream.
/// Zero flags clip both axes. `CLIP_X_ONLY` and `CLIP_Y_ONLY` select one axis.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct ClipNode {
    pub parent_id: u32,
    pub shape_id: u32,
    pub transform_id: u32,
    pub flags: u32,
}

impl Default for ClipNode {
    fn default() -> Self {
        Self { parent_id: CLIP_ROOT, shape_id: 0, transform_id: 0, flags: 0 }
    }
}

/// A rounded rectangle in the clip's local coordinates.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ClipShape {
    pub rect: [f32; 4],
    /// Top left, top right, bottom right, bottom left.
    pub radii: [f32; 4],
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawKind {
    Quad = 0,
    Glyph = 1,
    Image = 2,
    Curve = 3,
    Cutout = 4,
}

/// Premultiplied extended linear sRGB and linear alpha packed as four binary16 values.
pub type PackedColor = [u32; 2];

/// A single ordered instance with local bounds [x0, y0, x1, y1].
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct DrawItem {
    pub bounds: [f32; 4],
    pub color: PackedColor,
    pub kind: u32,
    pub clip_chain_id: u32,
    pub transform_id: u32,
    pub payload: [u32; 8],
    pub _pad: [u32; 3],
}

impl Default for DrawItem {
    fn default() -> Self {
        Self::new([0.0; 4], CLIP_ROOT, 0, [0; 2], DrawPayload::Quad(QuadDraw::default()))
    }
}

/// Start/end coordinates for linear gradients, or center and x/y radii for radial gradients.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GradientParam {
    pub geometry: [f32; 4],
    pub kind: u32,
    pub first_stop: u32,
    pub stop_count: u32,
    pub interpolation: u32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GradientStop {
    /// Uses the same encoding as DrawItem::color.
    pub color: PackedColor,
    pub position: f32,
    pub _pad: u32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ShadowParam {
    pub offset: [f32; 2],
    pub sigma: f32,
    pub spread: f32,
    /// Uses the same encoding as DrawItem::color.
    pub color: PackedColor,
    pub flags: u32,
    pub _pad: u32,
}

/// Three rows of [Y coefficient, U coefficient, V coefficient, offset].
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct VideoColorParam {
    pub matrix: [f32; 12],
    pub transfer: u32,
    pub headroom: f32,
    pub flags: u32,
    pub _pad: u32,
}

/// Parameter family determines the stream addressed by the returned index.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ParamRecord {
    Gradient(GradientParam),
    GradientStop(GradientStop),
    Shadow(ShadowParam),
    VideoColor(VideoColorParam),
}

/// Space zero addresses frame-transient curves. Other IDs address persistent chunks.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct CurveSpaceId(pub u32);

impl CurveSpaceId {
    pub const TRANSIENT: Self = Self(0);
}

/// A quadratic in path-local coordinates.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct QuadraticBezier {
    pub start: [f32; 2],
    pub control: [f32; 2],
    pub end: [f32; 2],
    pub _pad: [u32; 2],
}

/// Curve references for one constant-width interval on the selected axis.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct CurveBand {
    pub first_index: u32,
    pub index_count: u32,
    pub axis: u32,
    pub _pad: u32,
    pub interval: [f32; 2],
    pub _tail: [u32; 2],
}

/// Packs four binary16 scalars in low-to-high order within two words.
pub const fn pack_half4([a, b, c, d]: [f32; 4]) -> [u32; 2] {
    const fn bits(value: f32) -> u32 {
        half::f16::from_f32_const(value).to_bits() as u32
    }
    [bits(a) | (bits(b) << 16), bits(c) | (bits(d) << 16)]
}

pub fn unpack_half4([first, second]: [u32; 2]) -> [f32; 4] {
    [first as u16, (first >> 16) as u16, second as u16, (second >> 16) as u16].map(|bits| half::f16::from_bits(bits).to_f32())
}

/// Packs an authored color without clipping its extended linear RGB components.
pub fn pack_color(color: octara_core::model::theme::Color) -> PackedColor {
    let [r, g, b, a] = color.convert::<color::LinearSrgb>().components;
    let a = a.clamp(0.0, 1.0);
    if a == 0.0 { [0; 2] } else { pack_half4([r * a, g * a, b * a, a]) }
}

include!(concat!(env!("OUT_DIR"), "/frame_abi_layout.rs"));
include!(concat!(env!("OUT_DIR"), "/frame_payloads.rs"));

pub const FRAME_ABI_METAL_HEADER: &str = include_str!(concat!(env!("OUT_DIR"), "/frame_abi.h"));
pub const FRAME_ABI_GLSL_HEADER: &str = include_str!(concat!(env!("OUT_DIR"), "/frame_abi.glsl"));
