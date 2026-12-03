//! CPU-side painter-order control and atlas raster jobs.

use octara_core::model::{
    backdrop::{BackdropBlendMode, BackdropFilter},
    paint::{PaintInput, PaintMount, PaintProgram},
};
use std::ops::Range;

use super::abi::CurveDraw;

mod replay;

pub use replay::{ReplayAssetId, ReplayAssets, ReplayError, ReplayGlyphRasterJob, ReplayOps};

/// Read the enclosing target instead of the already drawn prefix of the current group.
pub const BACKDROP_READ_PARENT: u32 = 1;

/// Color and lighting adjustments to the sampled backdrop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BackdropStyle {
    pub saturation: f32,
    pub contrast: f32,
    pub vibrancy: f32,
    pub grain: f32,
    pub highlight: f32,
    pub chromatic: f32,
    pub blend_mode: BackdropBlendMode,
}

impl From<BackdropFilter> for BackdropStyle {
    fn from(filter: BackdropFilter) -> Self {
        let finite = |value: f32, identity| if value.is_finite() { value } else { identity };
        Self {
            saturation: finite(filter.saturation, 1.0),
            contrast: finite(filter.contrast, 1.0),
            vibrancy: finite(filter.vibrancy, 0.0),
            grain: finite(filter.grain, 0.0),
            highlight: finite(filter.highlight, 0.0),
            chromatic: finite(filter.chromatic, 0.0),
            blend_mode: filter.blend_mode,
        }
    }
}

impl Default for BackdropStyle {
    fn default() -> Self {
        BackdropFilter::new(0.0).into()
    }
}

impl BackdropStyle {
    pub(super) fn values(self) -> [f32; 6] {
        [self.saturation, self.contrast, self.vibrancy, self.grain, self.highlight, self.chromatic]
    }
}

/// Immutable author input and local target geometry for one explicit custom pass.
#[derive(Clone, Debug, PartialEq)]
pub struct CustomPassBinding {
    pub program: PaintProgram,
    pub input: PaintInput,
    pub mount: PaintMount,
    /// Local bounds. Transform and clip IDs index the accompanying frame streams.
    pub rect: [f32; 4],
    pub transform_id: u32,
    pub clip_chain_id: u32,
}

/// Paint operations are evaluated in stream order. Rects are [x0, y0, x1, y1]
/// in logical target coordinates. Backdrop sigma is in physical pixels and
/// tint uses the same color encoding as a draw item. Group format zero
/// inherits the enclosing target format.
#[derive(Clone, Debug, PartialEq)]
pub enum PassOp {
    DrawSpan(Range<u32>),
    BackdropBlur {
        rect: [f32; 4],
        sigma_px: f32,
        clip_chain_id: u32,
        tint: u32,
        style: BackdropStyle,
        flags: u32,
    },
    BeginGroup {
        rect: [f32; 4],
        opacity: f32,
        clip_chain_id: u32,
        target_format: u32,
        flags: u32,
    },
    EndGroup,
    /// Index into this frame's custom-pass bindings.
    CustomPass {
        pass_id: u32,
    },
}

/// A raster job resolved against a device's current atlas and curve tables.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphRasterJob {
    pub atlas_page: u32,
    /// X, y, width, and height of the destination region in atlas texels.
    pub rect_px: [u32; 4],
    pub outline: CurveDraw,
}
