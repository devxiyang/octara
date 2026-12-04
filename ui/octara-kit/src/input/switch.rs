//! Controlled on/off switches.

use crate::headless::input::switch::SwitchState;
use crate::theme::parts::focus_outline;
use crate::{
    action::button::control_methods,
    theme::{
        builder::{Root, impl_styled},
        feedback::emit_haptic,
    },
};
use octara::prelude::*;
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
        let thumb = hstack()
            .size(16)
            .shape(Shape::Capsule)
            .background(ColorToken::OnAccent)
            .animation(Animation::snappy())
            .style(StyleProp::PressedAncestorScale([1.25, 1.0]))
            .style_with(move |read, style| {
                let enabled = read.get(value);
                let pivot = if enabled { 1.0 } else { 0.0 };
                let displacement = if enabled { 12.0 } else { 0.0 };
                style.transform_3d(
                    octara_core::model::style::Transform3D::default()
                        .origin(octara_core::model::style::TransformOrigin {
                            x: octara_core::model::style::LayoutLength::Pct(pivot),
                            ..Default::default()
                        })
                        .translate(displacement, 0.0, 0.0),
                )
            })
            .style_patch(&self.thumb_style);
        let track = hstack()
            .text_direction(octara_core::model::style::Direction::Ltr)
            .child(thumb)
            .width(spacing_steps(8.0))
            .height(spacing_steps(5.0))
            .padding(spacing_steps(0.5))
            .align(octara::Align::Center)
            .shape(Shape::Capsule)
            .background(ColorToken::FillPressed)
            .animation(Animation::fade(0.12))
            .checked(move |read: &mut ReadCx<'_>| read.get(value))
            .style_in_env(move |r, env, style| {
                if r.get(value) {
                    style.background(if r.get(env.appears_active) { ColorToken::Accent } else { ColorToken::LabelTertiary })
                } else {
                    style
                }
            })
            .style_patch(&self.track_style);
        let target = focus_outline(hstack()).child(track.a11y_hidden()).align(Align::Center).distribute(Distribute::Center).style_in_env(
            |read, env, style| {
                if read.get(env.input_mode) == InputMode::Touch {
                    style.min_width(crate::TOUCH_TARGET).min_height(crate::TOUCH_TARGET)
                } else {
                    style
                }
            },
        );
        let mut element = SwitchState::controlled(value).switch(target);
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
