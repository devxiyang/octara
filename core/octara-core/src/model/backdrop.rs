//! Built-in backdrop effects for native painting.

use crate::model::paint::PaintProgram;
use crate::model::theme::Color;

/// How the tint mixes with the backdrop before compositing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum BackdropBlendMode {
    #[default]
    Normal,
    Multiply,
    Overlay,
    ColorDodge,
}

/// Filters the pixels already painted behind a rounded box on Metal or Vulkan.
/// Renderers that cannot filter the painter prefix use the box's ordinary paint.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BackdropFilter {
    /// Spatial sampling radius in logical pixels, limited to 256 device pixels.
    /// Zero keeps all reads at the current pixel.
    pub radius: f32,
    /// Saturation multiplier, with 0 for grayscale and 1 for the original saturation.
    pub saturation: f32,
    /// Contrast multiplier relative to middle gray. One preserves the original contrast.
    pub contrast: f32,
    /// Linear-light brightness added to the straight backdrop color.
    pub vibrancy: f32,
    /// Tint color and opacity.
    pub tint: Color,
    pub blend_mode: BackdropBlendMode,
    /// Strength of deterministic pixel grain.
    pub grain: f32,
    /// Strength of the analytic highlight on the top and left edges.
    pub highlight: f32,
    /// Strength of the chromatic fringe on blurred edges.
    pub chromatic: f32,
}

pub(crate) const OPAQUE_GLASS: f32 = 0.999;

pub(crate) fn resolve_glass_filter(mut filter: BackdropFilter, opacity: f32, reduced_transparency: bool) -> Option<BackdropFilter> {
    if reduced_transparency || opacity >= OPAQUE_GLASS {
        return None;
    }
    if opacity > 0.0 {
        let alpha = filter.tint.components[3];
        filter.tint = filter.tint.with_alpha(alpha + (1.0 - alpha) * opacity);
        filter.highlight *= 1.0 - opacity;
        filter.chromatic *= 1.0 - opacity;
    }
    Some(filter)
}

impl BackdropFilter {
    /// A neutral filter with the supplied sampling radius.
    pub const fn new(radius: f32) -> Self {
        Self {
            radius,
            saturation: 1.0,
            contrast: 1.0,
            vibrancy: 0.0,
            tint: Color::TRANSPARENT,
            blend_mode: BackdropBlendMode::Normal,
            grain: 0.0,
            highlight: 0.0,
            chromatic: 0.0,
        }
    }

    /// Frosted glass with a translucent tint, boosted saturation and a specular rim.
    pub const fn liquid_glass(radius: f32) -> Self {
        Self {
            saturation: 1.4,
            vibrancy: 0.025,
            tint: Color::new([1.0, 1.0, 1.0, 0.12]),
            grain: 0.006,
            highlight: 0.12,
            chromatic: 0.15,
            ..Self::new(radius)
        }
    }

    /// Sampling halo in device pixels. The blur is bounded to 256 device pixels.
    #[doc(hidden)]
    pub fn device_radius(self, scale: f32) -> f32 {
        if self.radius.is_finite() { (self.radius * scale).clamp(0.0, 256.0) } else { 0.0 }
    }
}

impl From<BackdropFilter> for PaintProgram {
    fn from(filter: BackdropFilter) -> Self {
        crate::model::custom::BackdropEffect::Builtin(filter).into()
    }
}
