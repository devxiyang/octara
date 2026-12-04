//! Bound boolean and mixed-state checkboxes.

use crate::headless::input::checkbox::{CheckValue, CheckboxState};
use crate::icons;
use crate::{
    action::button::{TOUCH_TARGET, control_methods},
    theme::{
        builder::{Root, impl_styled},
        feedback::emit_haptic,
        parts::focus_outline,
    },
};
use octara::prelude::*;
use std::sync::Arc;

/// A checkbox controlled by a boolean or [`Checked`]. Activating a mixed checkbox checks it.
#[must_use]
pub struct Checkbox<T: CheckValue = bool> {
    root: Root,
    value: Binding<T>,
    haptic: Option<HapticToken>,
}

/// Creates a checkbox. Supply its accessible name with `.label(...)`.
#[ui]
#[track_caller]
pub fn checkbox<T: CheckValue>(value: Binding<T>) -> Checkbox<T> {
    Checkbox { root: Root::default(), value, haptic: Some(HapticToken::Selection) }
}

impl<T: CheckValue> Checkbox<T> {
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
        let visual = hstack()
            .size(spacing_steps(4.0))
            .align(octara::Align::Center)
            .distribute(octara::Distribute::Center)
            .corner_radius(RadiusToken::Small)
            .border(1.0)
            .border_color(ColorToken::Border)
            .background(ColorToken::Canvas)
            .style_in_env(move |read, env, style| {
                if read.get(value).checked() == Checked::Unchecked {
                    return style;
                }
                let color = if read.get(env.appears_active) { ColorToken::Accent } else { ColorToken::LabelTertiary };
                style.background(color).border_color(color)
            })
            .animation(Animation::fade(0.16))
            .checked(move |read: &mut ReadCx<'_>| read.get(value).checked() != Checked::Unchecked)
            .child(keyed(
                move |read| match read.get(value).checked() {
                    Checked::Unchecked => "unchecked",
                    Checked::Checked => "checked",
                    Checked::Mixed => "mixed",
                },
                checkbox_mark,
            ));
        let mut element = CheckboxState::controlled(value).checkbox(toggle_target(visual));
        if let Some(token) = self.haptic {
            element = element.on_toggle(move |write| emit_haptic(write, token));
        }
        self.root.apply(element)
    }
}

fn checkbox_mark(_: &mut BuildCx<'_>, mark: &&str) -> Option<El> {
    let glyph = match *mark {
        "checked" => icons::CHECK,
        "mixed" => icons::MINUS,
        _ => return None,
    };
    Some(icon(glyph.into()).size(spacing_steps(3.0)).foreground(ColorToken::OnAccent).animation(Animation::interactive()).transition(
        Transition::asymmetric(
            TransitionPhase::new(Animation::spring(0.24, 0.16), 0.6, TransitionOffset::None),
            Transition::scale(0.6).remove,
        ),
    ))
}

pub(super) fn toggle_target(visual: El) -> El {
    focus_outline(hstack())
        .child(visual.a11y_hidden())
        .align(octara::Align::Center)
        .distribute(octara::Distribute::Center)
        .border_color(Color::TRANSPARENT)
        .shape(Shape::Concentric)
        .animation(Animation::interactive())
        .pressed(|style| style.transform_3d(Transform3D::default().scale(0.92, 0.92, 1.0)))
        .for_input_mode(InputMode::Touch, |style| style.min_width(TOUCH_TARGET).min_height(TOUCH_TARGET))
}

impl_styled!([T: CheckValue] Checkbox<T>);

impl<T: CheckValue> IntoView for Checkbox<T> {
    #[track_caller]
    fn into_view(self) -> View {
        self.build().into_view()
    }

    fn with_component(self, component: Component) -> Self {
        self.configure(move |element| element.with_component(component))
    }
}
