//! Labeled actions with an exposed pressed state.

use super::button::{Button, ButtonVariant, ControlSize, appearance_methods, control_methods, raw_button};
use crate::headless::action::toggle::ToggleState;
use crate::theme::feedback::emit_haptic;
use octara::prelude::*;
use std::sync::Arc;

/// A button that toggles a controlled pressed state.
#[must_use]
pub struct ToggleButton {
    button: Button,
    pressed: Option<ToggleState>,
    haptic: Option<HapticToken>,
}

/// Creates a toggle button. Bind its pressed state with `.pressed(...)`.
#[ui]
#[track_caller]
pub fn toggle_button(label: impl IntoText) -> ToggleButton {
    ToggleButton { button: raw_button(label), pressed: None, haptic: Some(HapticToken::Selection) }
}

impl ToggleButton {
    appearance_methods!();
    control_methods!(button.root);

    pub fn pressed(mut self, pressed: Binding<bool>) -> Self {
        self.pressed = Some(ToggleState::controlled(pressed));
        self
    }

    pub fn label(mut self, label: impl IntoProp<Arc<str>>) -> Self {
        self.button = self.button.label(label);
        self
    }

    pub fn variant(mut self, variant: ButtonVariant) -> Self {
        self.button = self.button.variant(variant);
        self
    }

    pub fn control_size(mut self, size: ControlSize) -> Self {
        self.button = self.button.control_size(size);
        self
    }

    pub fn leading(mut self, leading: impl IntoView) -> Self {
        self.button = self.button.leading(leading);
        self
    }

    pub fn trailing(mut self, trailing: impl IntoView) -> Self {
        self.button = self.button.trailing(trailing);
        self
    }

    pub fn style_label(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.button = self.button.style_label(style);
        self
    }

    pub fn style_content(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.button = self.button.style_content(style);
        self
    }

    pub fn haptic(mut self, feedback: impl Into<Option<HapticToken>>) -> Self {
        self.haptic = feedback.into();
        self
    }

    /// Runs after the binding has been updated.
    pub fn on_toggle(self, toggle: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.configure(move |element| element.on_toggle(toggle))
    }

    fn configure(mut self, configure: impl FnOnce(El) -> El + 'static) -> Self {
        self.button = self.button.configure(configure);
        self
    }

    /// Resolves the toggle button to its semantic element for typed authoring APIs.
    #[track_caller]
    pub fn build(self) -> El {
        self.button.build_inner(&|element| {
            let Some(pressed) = self.pressed else {
                return element.checked(false);
            };
            let mut element = pressed
                .button(element)
                .for_state(State::CHECKED, |style| style.background(ColorToken::Accent.alpha(0.14)).foreground(ColorToken::Accent));
            if let Some(token) = self.haptic {
                element = element.on_toggle(move |write| emit_haptic(write, token));
            }
            element
        })
    }
}

impl Styled for ToggleButton {
    fn push_styles(mut self, properties: &[StyleProp]) -> Self {
        self.button = self.button.push_styles(properties);
        self
    }
}

impl IntoView for ToggleButton {
    #[track_caller]
    fn into_view(self) -> View {
        self.build().into_view()
    }

    fn with_component(self, component: Component) -> Self {
        self.configure(move |element| element.with_component(component))
    }
}
