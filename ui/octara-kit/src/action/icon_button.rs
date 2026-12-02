//! Icon-only controls with accessible names and tooltips.

use super::button::{TOUCH_TARGET, control_methods, tactile};
use crate::theme::{
    builder::{Root, impl_styled},
    feedback::emit_haptic,
    parts::button_root,
};
use octara::prelude::*;
use std::sync::Arc;

/// An icon-only action. Give each icon button a meaningful accessible label.
#[must_use]
pub struct IconButton {
    root: Root,
    glyph: Icon,
    icon_size: Option<Length>,
    label: Option<Arc<str>>,
    tooltip: Option<Prop<Arc<str>>>,
    haptic: Option<HapticToken>,
    has_press: bool,
}

/// Creates an icon-only button. Set the accessible name with `.label(...)`.
#[ui]
#[track_caller]
pub fn icon_button(glyph: impl Into<Icon>) -> IconButton {
    IconButton {
        root: Root::default(),
        glyph: glyph.into(),
        icon_size: None,
        label: None,
        tooltip: None,
        haptic: Some(HapticToken::ImpactLight),
        has_press: false,
    }
}

impl IconButton {
    control_methods!(root);

    /// Sets the inner glyph size independently from the button target size.
    pub fn icon_size(mut self, size: impl Into<Length>) -> Self {
        self.icon_size = Some(size.into());
        self
    }

    /// Sets the accessible name of the action. Does not show a hover tooltip unless `.tooltip(...)` is also set.
    pub fn label(mut self, label: impl Into<Arc<str>>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Sets an explicit hover tooltip independent from the accessible `.label(...)`.
    pub fn tooltip(mut self, tooltip: impl IntoProp<Arc<str>>) -> Self {
        self.tooltip = Some(tooltip.into_prop());
        self
    }

    pub fn preserve_focus_on_press(self) -> Self {
        self.configure(El::preserve_focus_on_press)
    }

    pub fn selected(self, selected: impl IntoProp<bool>) -> Self {
        let selected = selected.into_prop();
        self.configure(move |element| element.selected(selected))
    }

    pub fn haptic(mut self, feedback: impl Into<Option<HapticToken>>) -> Self {
        self.haptic = feedback.into();
        self
    }

    pub fn on_press(mut self, press: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.has_press = true;
        self.configure(move |element| element.on_press(press))
    }

    fn configure(mut self, configure: impl FnOnce(El) -> El + 'static) -> Self {
        self.root = self.root.configure(configure);
        self
    }

    /// Resolves the button to its semantic element for typed authoring APIs.
    #[track_caller]
    pub fn build(self) -> El {
        let mut glyph = icon(self.glyph).a11y_hidden();
        if let Some(size) = self.icon_size {
            glyph = glyph.size(size);
        }
        let mut element = icon_target().child(glyph);
        if let Some(label) = self.label {
            element = element.label(label);
        }
        if let Some(tooltip) = self.tooltip {
            element = element.tooltip(tooltip);
        }
        if self.has_press
            && let Some(token) = self.haptic
        {
            element = element.on_press(move |write| emit_haptic(write, token));
        }
        self.root.apply(element)
    }
}

pub(crate) fn icon_target() -> El {
    tactile(button_root(el()))
        .items_center()
        .justify_center()
        .size(sp(7.0))
        .shrink_0()
        .when(When::Touch, |p| p.min_w(TOUCH_TARGET).min_h(TOUCH_TARGET))
        .rounded(RadiusToken::Md)
        .border_color(Color::TRANSPARENT)
        .text_color(ColorToken::TextMuted)
        .when(State::HOVER, |p| p.bg(ColorToken::SurfaceHover).text_color(ColorToken::Text))
        .when(State::PRESSED, |p| p.bg(ColorToken::SurfacePressed))
}

impl_styled!(IconButton);

impl IntoView for IconButton {
    #[track_caller]
    fn into_view(self) -> View {
        self.build().into_view()
    }

    fn with_component(self, component: Component) -> Self {
        self.configure(move |element| element.with_component(component))
    }
}
