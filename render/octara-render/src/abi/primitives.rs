//! Fixed-size payloads shared by the native shader backends.

use super::{NO_TEXTURE, unpack_half2, unpack_half4};
use bytemuck::{Pod, Zeroable};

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
    pub radius_and_border: u32,
    /// The low half stores the angle for linear gradients.
    pub effect: u32,
}

impl Default for QuadPayload {
    fn default() -> Self {
        Self { rect: [0.0; 4], color: 0, texture: NO_TEXTURE, radius_and_border: 0, effect: 0 }
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ShadowPayload {
    pub rect: [f32; 4],
    pub color: u32,
    pub radius_and_sigma: u32,
    /// The low half stores the spread.
    pub spread: u32,
    pub _pad: u32,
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

/// An immutable glyph outline shared across windows in em coordinates.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GlyphOutline {
    pub bounds: [f32; 4],
    pub first_band: u32,
    pub band_count: u32,
    pub flags: u32,
    pub _pad: u32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct CutoutPayload {
    pub rect: [f32; 4],
    pub radii: [u32; 2],
    pub _pad: [u32; 2],
}

impl CutoutPayload {
    pub fn corner_radii(self) -> [f32; 4] {
        unpack_half4(self.radii)
    }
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
    /// The low half stores the logical blur radius.
    pub radius: u32,
    pub operation: u32,
    pub flags: u32,
}

impl BackdropPayload {
    pub fn blur_radius(self) -> f32 {
        unpack_half2(self.radius)[0]
    }
}

/// Optical parameters referenced by a backdrop primitive.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct BackdropParameters {
    pub radii: [u32; 2],
    pub saturation: f32,
    pub contrast: f32,
    pub vibrancy: f32,
    pub grain: f32,
    pub highlight: f32,
    pub chromatic: f32,
}

impl Default for BackdropParameters {
    fn default() -> Self {
        Self { radii: [0; 2], saturation: 1.0, contrast: 1.0, vibrancy: 0.0, grain: 0.0, highlight: 0.0, chromatic: 0.0 }
    }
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
