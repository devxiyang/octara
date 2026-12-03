//! Controlled on/off switches.

use super::checkbox::toggle_target;
use crate::{
    action::button::control_methods,
    theme::{
        builder::{Root, impl_styled},
        feedback::emit_haptic,
    },
};
use octara::prelude::*;
use octara_headless::input::switch::SwitchState;
use std::sync::Arc;

/// An on/off control bound to a boolean.
#[must_use]
pub struct Switch {
    root: Root,
    value: Binding<bool>,
    haptic: Option<HapticToken>,
    track_style: StylePatch,
    thumb_style: StylePatch,
}

/// Creates a switch. Supply its accessible name with `.label(...)`.
#[ui]
#[track_caller]
pub fn switch(value: Binding<bool>) -> Switch {
    Switch {
        root: Root::default(),
        value,
        haptic: Some(HapticToken::Selection),
        track_style: StylePatch::default(),
        thumb_style: StylePatch::default(),
    }
}

impl Switch {
    control_methods!(root);

    pub fn label(mut self, label: impl IntoProp<Arc<str>>) -> Self {
        let label = label.into_prop();
        self.root = self.root.label(label);
        self
    }

    pub fn haptic(mut self, feedback: impl Into<Option<HapticToken>>) -> Self {
        self.haptic = feedback.into();
        self
    }

    pub fn style_track(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.track_style = style(self.track_style);
        self
    }

    pub fn style_thumb(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.thumb_style = style(self.thumb_style);
        self
    }

    /// Runs after the binding has been updated.
    pub fn on_toggle(self, toggle: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.configure(move |element| element.on_toggle(toggle))
    }

    fn configure(mut self, configure: impl FnOnce(El) -> El + 'static) -> Self {
        self.root = self.root.configure(configure);
        self
    }

    #[track_caller]
    pub fn build(self) -> El {
        let value = self.value;
        let thumb = el()
            .size(sp(4.0))
            .rounded(Radius::Full)
            .bg(ColorToken::AccentText)
            .motion_tactile()
            .checked(bind(move |read| read.get(value)))
            .when(State::CHECKED, |style| style.translate_x(sp(3.0)))
            .style_patch(&self.thumb_style);
        let track = el()
            .child(thumb)
            .w(sp(8.0))
            .h(sp(5.0))
            .p(sp(0.5))
            .items_center()
            .rounded(Radius::Full)
            .bg(ColorToken::SurfacePressed)
            .motion_color()
            .checked(move |read: &mut ReadCx<'_>| read.get(value))
            .when(State::CHECKED, |style| style.bg_accent())
            .style_patch(&self.track_style);
        let mut element = SwitchState::controlled(value).switch(toggle_target(track));
        if let Some(token) = self.haptic {
            element = element.on_toggle(move |write| emit_haptic(write, token));
        }
        self.root.apply(element)
    }
}

impl_styled!(Switch);

impl IntoView for Switch {
    #[track_caller]
    fn into_view(self) -> View {
        self.build().into_view()
    }

    fn with_component(self, component: Component) -> Self {
        self.configure(move |element| element.with_component(component))
    }
}
