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
    let chromatic = finite(filter.chromatic, 0.0).clamp(0.0, 1.0);
    if chromatic > 0.0 {
        let fringe = f64::from(chromatic) * 0.18;
        layers.push(format!(
            "linear-gradient(105deg,rgb(126 181 255 / {fringe}),transparent 3px,transparent calc(100% - 3px),rgb(255 159 140 / {fringe}))"
        ));
        layers.push(format!("linear-gradient(to top,rgb(0 0 0 / {fringe}),transparent 1px)"));
    }
    if !layers.is_empty() {
        let _ = write!(css, "background-image:{};", layers.join(","));
    }
}

pub(super) fn resolve(
    css: &mut String,
    tree: &octara::tree::Tree,
    node: octara::tree::NodeId,
    device_scale: f32,
    v: octara_core::model::style::Visual,
    backdrop_property: Option<&str>,
    gradient: Option<String>,
) {
    use octara_core::model::custom::BackdropEffect;
    let program = tree.paint(node).and_then(|slot| slot.custom.as_ref()).map(|custom| &custom.program);
    let backdrop = program.and_then(|program| program.downcast_ref::<BackdropEffect>());
    let direct = tree.backdrop_style(node);
    let nested = (direct.is_some() || v.material.is_some()) && tree.has_backdrop_material_ancestor(node);
    let backdrop_filter = backdrop_property.and_then(|property| {
        let (filter, scale) = match backdrop {
            Some(BackdropEffect::Builtin(_)) if !nested => (direct?.backdrop?, device_scale),
            _ if program.is_none() && !nested => (tree.material_style(node, v.material?).backdrop?, 1.0),
            _ => return None,
        };
        Some((property, filter, scale))
    });
    if let Some((property, filter, scale)) = backdrop_filter {
        let overlays_background = v.material.is_none();
        style(css, property, filter, scale, v.background.filter(|_| overlays_background), gradient.filter(|_| overlays_background));
    } else {
        let fallback = direct.map(|style| style.fallback).or_else(|| {
            v.material.and_then(|material| {
                if nested { Some(tree.material_style(node, material).fallback) } else { tree.opaque_glass_fallback(node, material) }
            })
        });
        let gradient = gradient.filter(|_| fallback.is_none());
        let background = fallback.or(v.background).map_or_else(|| "transparent".into(), color);
        if cfg!(feature = "webgpu") && program.is_some() && backdrop.is_none() {
            css.push_str("--octara-gpu-background:initial;--octara-gpu-background-image:initial;");
            let _ = write!(css, "background:var(--octara-gpu-background,{background});");
            if let Some(gradient) = gradient {
                let _ = write!(css, "background-image:var(--octara-gpu-background-image,{gradient});");
            }
        } else {
            let _ = write!(css, "background:{background};");
            if let Some(gradient) = gradient {
                let _ = write!(css, "background-image:{gradient};");
            }
        }
    }
}
