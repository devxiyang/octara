//! Perceptual system colors, compiled into sRGB swatches by the build script.

use color::{AlphaColor, Oklch, OpaqueColor};

const fn oklch(lightness: f32, chroma: f32, hue: f32) -> OpaqueColor<Oklch> {
    OpaqueColor::new([lightness, chroma, hue])
}

macro_rules! palette {
    ($( $token:ident: ($($light:tt)*) / ($($dark:tt)*) ),+ $(,)?) => {
        pub const SYSTEM_SWATCHES: &[(&str, [AlphaColor<Oklch>; 2])] = &[
            $((stringify!($token), [palette!(@swatch $($light)*), palette!(@swatch $($dark)*)])),+
        ];
    };
    (@swatch $l:literal, $c:literal, $h:literal; $alpha:literal) => {
        oklch($l, $c, $h).with_alpha($alpha)
    };
    (@swatch $l:literal, $c:literal, $h:literal) => {
        oklch($l, $c, $h).with_alpha(1.0)
    };
}

// Light / dark. Keep the surface ramp opaque so compositing cannot move
// the lightness steps. Tint sources for overlays are calibrated separately.
palette! {
    canvas:           (1.000, 0.000, 0.0) / (0.220, 0.003, 270.0),
    surface:          (0.974, 0.003, 270.0) / (0.255, 0.004, 270.0),
    elevated:         (1.000, 0.000, 0.0) / (0.295, 0.005, 270.0),
    fill:             (0.949, 0.004, 270.0) / (0.325, 0.005, 270.0),
    fill_hover:       (0.925, 0.005, 270.0) / (0.355, 0.006, 270.0),
    fill_pressed:     (0.891, 0.007, 270.0) / (0.385, 0.007, 270.0),
    fill_selected:    (0.891, 0.007, 270.0) / (0.385, 0.007, 270.0),
    label:            (0.262, 0.006, 270.0) / (0.960, 0.003, 270.0),
    label_secondary:  (0.466, 0.010, 270.0) / (0.795, 0.006, 270.0),
    label_tertiary:   (0.554, 0.010, 270.0) / (0.685, 0.007, 270.0),
    label_quaternary: (0.650, 0.011, 270.0) / (0.574, 0.008, 270.0),
    border:           (0.395, 0.010, 270.0; 0.16) / (0.510, 0.008, 270.0; 0.32),
    separator:        (0.430, 0.009, 270.0; 0.11) / (0.445, 0.008, 270.0; 0.29),
    outline:          (0.572, 0.012, 270.0; 0.90) / (0.625, 0.009, 270.0; 0.81),
    accent:           (0.602765, 0.217712, 257.423_86) / (0.624254, 0.205577, 255.486_11),
    accent_hover:     (0.558859, 0.200617, 257.275_8) / (0.685444, 0.169850, 252.992_55),
    on_accent:        (1.000, 0.000, 0.0) / (1.000, 0.000, 0.0),
    focus:            (0.602765, 0.217712, 257.423_86) / (0.670, 0.170, 253.0),
    selection:        (0.695, 0.163, 253.0; 0.27) / (0.566, 0.155, 253.0; 0.35),
    info:             (0.602765, 0.217712, 257.423_86) / (0.624254, 0.205577, 255.486_11),
    success:          (0.565, 0.150, 148.0) / (0.765, 0.167, 148.0),
    warning:          (0.582, 0.140, 66.0) / (0.796, 0.154, 72.0),
    danger:           (0.556, 0.195, 25.0) / (0.715, 0.165, 22.0),
    accent_pressed:   (0.500585, 0.175168, 256.641_14) / (0.546896, 0.185392, 255.806_96),
    accent_subtle:    (0.744, 0.146, 253.0; 0.18) / (0.513, 0.131, 254.0; 0.28),
    accent_border:    (0.625, 0.177, 253.0; 0.48) / (0.608, 0.162, 254.0; 0.55),
}
