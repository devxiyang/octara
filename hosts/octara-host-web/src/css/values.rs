//! CSS scalar values and shared declaration writers.

use octara_core::model::motion::{Curve, Motion};
use octara_core::model::paint::ObjectFit;
use octara_core::model::style::{Contain, LayoutLength};
use octara_core::model::theme::Color;
use std::fmt::Write;

pub(super) fn transitions(css: &mut String, motion: Motion) {
    let groups: [(Curve, &[&str]); 2] =
        [(motion.color, &["color", "background-color", "border-color", "box-shadow", "outline-color"]), (motion.opacity, &["opacity"])];
    let mut separator = "transition:";
    for (curve, names) in groups {
        let (duration, easing) = match curve {
            Curve::Fade(duration) => (duration, "cubic-bezier(0.4,0,0.2,1)"),
            Curve::EaseOut(duration) => (duration, "cubic-bezier(0.33,1,0.68,1)"),
            _ => continue,
        };
        if duration.is_finite() && duration > 0.0 {
            for name in names {
                let _ = write!(css, "{separator}{name} {duration}s {easing}");
                separator = ",";
            }
        }
    }
    if separator == "," {
        css.push(';');
    }
}

pub(super) fn length(value: LayoutLength) -> String {
    match value {
        LayoutLength::Px(px) => format!("{px}px"),
        LayoutLength::Pct(fraction) => format!("{}%", fraction * 100.0),
        LayoutLength::Calc { pct, px } => {
            let operator = if px.is_sign_negative() { '-' } else { '+' };
            format!("calc({}% {operator} {}px)", pct * 100.0, px.abs())
        }
    }
}

pub(super) fn length_or_auto(value: Option<LayoutLength>) -> String {
    value.map_or_else(|| "auto".into(), length)
}

pub(crate) fn color(value: Color) -> String {
    let c = value.to_rgba8();
    format!("#{:02x}{:02x}{:02x}{:02x}", c.r, c.g, c.b, c.a)
}

pub(crate) fn text_decoration(css: &mut String, underline: bool, strike: bool) {
    css.push_str(match (underline, strike) {
        (true, true) => "text-decoration:underline line-through;",
        (true, false) => "text-decoration:underline;",
        (false, true) => "text-decoration:line-through;",
        (false, false) => "",
    });
}

pub(crate) fn font_family(family: &str) -> &str {
    if family.chars().all(|ch| ch.is_alphanumeric() || matches!(ch, ' ' | '-' | '_')) { family } else { "system-ui" }
}

pub(crate) fn object_fit(fit: ObjectFit) -> &'static str {
    match fit {
        ObjectFit::Fill => "fill",
        ObjectFit::Contain => "contain",
        ObjectFit::Cover => "cover",
        ObjectFit::ScaleDown => "scale-down",
        ObjectFit::None => "none",
    }
}

pub(super) fn containment(css: &mut String, contain: Contain) {
    let value = match contain {
        Contain::STRICT => "strict",
        Contain::CONTENT => "content",
        Contain::LAYOUT => "layout",
        Contain::SIZE => "size",
        Contain::PAINT => "paint",
        value if value == Contain::LAYOUT | Contain::SIZE => "layout size",
        value if value == Contain::SIZE | Contain::PAINT => "size paint",
        _ => return,
    };
    css.push_str("contain:");
    css.push_str(value);
    css.push(';');
}
