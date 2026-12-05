//! Corner radii and drop shadow tokens.

use super::{Color, ColorValue, Theme, inline::Inline};

/// A drop shadow. As in CSS, `blur_radius` is twice the
/// Gaussian's standard deviation. Positive spread grows the shape, while negative spread shrinks it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct BoxShadow {
    pub color: Color,
    pub offset: (f32, f32),
    pub blur_radius: f32,
    pub spread_radius: f32,
}

impl BoxShadow {
    /// A sharp shadow offset by `(x, y)`.
    pub fn new(x: f32, y: f32, color: Color) -> Self {
        BoxShadow { color, offset: (x, y), blur_radius: 0.0, spread_radius: 0.0 }
    }
    pub fn blur_radius(self, r: f32) -> Self {
        BoxShadow { blur_radius: r.max(0.0), ..self }
    }
    pub fn spread_radius(self, r: f32) -> Self {
        BoxShadow { spread_radius: r, ..self }
    }
}

/// A corner radius from the current theme.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RadiusToken {
    None,
    ExtraSmall,
    Small,
    Medium,
    Large,
    ExtraLarge,
    Panel,
    Window,
    Presentation,
}

/// A silhouette for a fill or a clipping boundary.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Rounded(crate::model::style::Radius),
    Capsule,
    Circle,
    Concentric,
}

/// The theme's silhouette for controls authored with a concentric shape.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ControlShape {
    /// Uses the nearest rounded container's corner or the medium radius token.
    #[default]
    Rounded,
    /// Rounds the ends to match the control's shorter dimension.
    Pill,
    /// Uses the extra-small radius token.
    Sharp,
}

/// Semantic depth of a surface above its content.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Elevation {
    #[default]
    Flat,
    Subtle,
    Floating,
    Modal,
}

/// Outer shadows and inner highlights associated with the theme's elevations.
#[derive(Clone, Debug, PartialEq)]
pub struct Elevations {
    layers: [ShadowLayers; 4],
    rim_highlights: [Option<ColorValue>; 4],
}

impl Elevations {
    pub fn set(&mut self, depth: Elevation, shadows: impl IntoIterator<Item = BoxShadow>) {
        self.layers[depth as usize] = shadow_layers(shadows);
    }

    pub fn get(&self, depth: Elevation) -> &[BoxShadow] {
        self.layers[depth as usize].as_slice()
    }

    pub fn set_rim_highlight(&mut self, depth: Elevation, color: Option<ColorValue>) {
        self.rim_highlights[depth as usize] = color;
    }

    pub fn rim_highlight(&self, depth: Elevation) -> Option<ColorValue> {
        self.rim_highlights[depth as usize]
    }
}

pub(super) type ShadowLayers = Inline<BoxShadow, { Theme::SHADOW_LAYER_CAPACITY }>;

#[track_caller]
pub(super) fn shadow_layers(shadows: impl IntoIterator<Item = BoxShadow>) -> ShadowLayers {
    let mut layers = Inline::new(BoxShadow::new(0.0, 0.0, Color::TRANSPARENT));
    for shadow in shadows {
        assert!(layers.push(shadow), "too many theme shadow layers (maximum {})", Theme::SHADOW_LAYER_CAPACITY);
    }
    layers
}

impl Default for Elevations {
    fn default() -> Self {
        let shade = |y, blur, alpha| BoxShadow::new(0.0, y, Color::BLACK.with_alpha(alpha)).blur_radius(blur);
        let rim = |alpha| Some(Color::WHITE.with_alpha(alpha).into());
        Self {
            layers: [
                shadow_layers([]),
                shadow_layers([shade(1.0, 4.0, 0.08)]),
                shadow_layers([shade(2.0, 6.0, 0.08), shade(5.0, 18.0, 0.14)]),
                shadow_layers([shade(5.0, 16.0, 0.12), shade(14.0, 38.0, 0.20)]),
            ],
            rim_highlights: [None, rim(0.024), rim(0.034), rim(0.045)],
        }
    }
}
