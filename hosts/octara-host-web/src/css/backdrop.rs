use super::color;
use octara_core::model::backdrop::BackdropFilter;
use octara_core::model::theme::Color;
use std::fmt::Write;

pub(super) fn style(
    css: &mut String,
    property: &str,
    filter: BackdropFilter,
    scale: f32,
    background: Option<Color>,
    gradient: Option<String>,
) {
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let finite = |value: f32, default| if value.is_finite() { value } else { default };
    let radius = f64::from(filter.device_radius(scale)) / f64::from(scale);
    let saturation = finite(filter.saturation, 1.0).max(0.0);
    let contrast = finite(filter.contrast, 1.0).max(0.0);
    // Approximate the shader's additive lift at the middle gray point with CSS brightness.
    let brightness = (1.0 + 2.0 * f64::from(finite(filter.vibrancy, 0.0))).max(0.0);
    let _ = write!(css, "{property}:blur({radius}px) saturate({saturation}) contrast({contrast}) brightness({brightness});");
    let _ = write!(css, "background:{};", color(filter.tint));

    // CSS backgrounds share the box's rounded outline. Put the author's paint above the glass tint and rim.
    let mut layers: Vec<_> = gradient.into_iter().collect();
    if let Some(background) = background {
        let background = color(background);
        layers.push(format!("linear-gradient({background},{background})"));
    }
    let highlight = finite(filter.highlight, 0.0).clamp(0.0, 1.0);
    if highlight > 0.0 {
        layers.push(format!("linear-gradient(to right,rgb(255 255 255 / {highlight}),transparent 2px)"));
        layers.push(format!("linear-gradient(to bottom,rgb(255 255 255 / {highlight}),transparent 2px)"));
    }
    if !layers.is_empty() {
        let _ = write!(css, "background-image:{};", layers.join(","));
    }
}
