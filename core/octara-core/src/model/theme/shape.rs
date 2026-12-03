//! Corner radii and drop shadow tokens.

use super::{Color, Theme, inline::Inline};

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

/// Corner radius steps (Tailwind v4 `rounded-xs` … `rounded-4xl`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RadiusToken {
    None,
    Xs,
    Sm,
    Md,
    Lg,
    Xl,
    Xl2,
    Xl3,
    Xl4,
}

/// Shadow steps (Tailwind `shadow-2xs` … `shadow-2xl`, GPUI's `shadow_*`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ShadowToken {
    None,
    Xs2,
    Xs,
    Sm,
    Md,
    Lg,
    Xl,
    Xl2,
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

/// Tailwind v4's shadows (black at 5–25 %), as GPUI's `shadow_*` use them.
pub(super) fn tailwind_shadows() -> [ShadowLayers; 8] {
    let black = |a: f32| Color::new([0.0, 0.0, 0.0, a]);
    let s = |y: f32, blur: f32, spread: f32, a: f32| BoxShadow::new(0.0, y, black(a)).blur_radius(blur).spread_radius(spread);
    [
        shadow_layers([]),
        shadow_layers([s(1.0, 0.0, 0.0, 0.05)]),
        shadow_layers([s(1.0, 2.0, 0.0, 0.05)]),
        shadow_layers([s(1.0, 3.0, 0.0, 0.1), s(1.0, 2.0, -1.0, 0.1)]),
        shadow_layers([s(4.0, 6.0, -1.0, 0.1), s(2.0, 4.0, -2.0, 0.1)]),
        shadow_layers([s(10.0, 15.0, -3.0, 0.1), s(4.0, 6.0, -4.0, 0.1)]),
        shadow_layers([s(20.0, 25.0, -5.0, 0.1), s(8.0, 10.0, -6.0, 0.1)]),
        shadow_layers([s(25.0, 50.0, -12.0, 0.25)]),
    ]
}
