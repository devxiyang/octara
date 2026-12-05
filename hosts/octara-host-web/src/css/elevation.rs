use super::color;
use octara_core::model::style::Shadows;
use octara_core::model::theme::{Material, Theme};
use std::fmt::Write;

pub(super) fn write(css: &mut String, shadow: Shadows, theme: &Theme, material: Option<Material>) {
    let shadows = shadow.resolve(theme);
    let rim = shadow.rim_highlight(theme, material).filter(|color| color.components[3] > 0.0);
    if shadows.is_empty() && rim.is_none() {
        return;
    }
    css.push_str("box-shadow:");
    if let Some(rim) = rim {
        let _ = write!(css, "inset 0 0 0 1px {}", color(rim));
    }
    for (index, shadow) in shadows.iter().enumerate() {
        if rim.is_some() || index != 0 {
            css.push(',');
        }
        let _ = write!(
            css,
            "{}px {}px {}px {}px {}",
            shadow.offset.0,
            shadow.offset.1,
            shadow.blur_radius,
            shadow.spread_radius,
            color(shadow.color)
        );
    }
    css.push(';');
}
