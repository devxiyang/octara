//! Themed buttons with leading and trailing content and a retained loading state.

use crate::theme::{
    builder::{Root, impl_styled},
    feedback::emit_haptic,
    parts::button_part,
};
use octara::prelude::*;
use std::sync::Arc;

pub(crate) const TOUCH_TARGET: f32 = 44.0;

/// The visual size of a Kit control. Touch targets are at least 44 by 44.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ControlSize {
    Small,
    #[default]
    Regular,
    Large,
}

/// The emphasis and purpose of a button.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonVariant {
    Primary,
    #[default]
    Secondary,
    Ghost,
    Destructive,
}

/// A labeled action with optional leading and trailing content.
#[must_use]
pub struct Button {
    pub(super) root: Root,
    label: El,
    leading: Option<View>,
    trailing: Option<View>,
    variant: ButtonVariant,
    size: ControlSize,
    loading: Option<Loading>,
    content_style: StylePatch,
    haptic: Option<HapticToken>,
    has_press: bool,
}

/// Creates a medium, secondary button.
#[ui]
#[track_caller]
pub fn button(label: impl IntoText) -> Button {
    raw_button(label)
}

#[track_caller]
pub(super) fn raw_button(label: impl IntoText) -> Button {
    button_with_label(text(label))
}

fn button_with_label(label: El) -> Button {
    Button {
        root: Root::default(),
        label: label.select_none().min_width(0),
        leading: None,
        trailing: None,
        variant: ButtonVariant::Secondary,
        size: ControlSize::Regular,
        loading: None,
        content_style: StylePatch::default(),
        haptic: Some(HapticToken::ImpactLight),
        has_press: false,
    }
}

macro_rules! appearance_methods {
    () => {
        pub fn primary(self) -> Self {
            self.variant(ButtonVariant::Primary)
        }

        pub fn secondary(self) -> Self {
            self.variant(ButtonVariant::Secondary)
        }

        pub fn ghost(self) -> Self {
            self.variant(ButtonVariant::Ghost)
        }

        pub fn destructive(self) -> Self {
            self.variant(ButtonVariant::Destructive)
        }
    };
}

pub(super) use appearance_methods;

macro_rules! control_methods {
    ($root:ident $(.$field:ident)*) => {
        pub fn test_id(mut self, id: impl IntoProp<::std::sync::Arc<str>>) -> Self {
            let id = id.into_prop();
            self.$root$(.$field)* = self.$root$(.$field)*.test_id(id);
            self
        }

        pub fn disabled(mut self, disabled: impl IntoProp<bool>) -> Self {
            let disabled = disabled.into_prop();
            self.$root$(.$field)* = self.$root$(.$field)*.disabled(disabled);
            self
        }

        pub fn autofocus(mut self) -> Self {
            self.$root$(.$field)* = self.$root$(.$field)*.autofocus();
            self
        }
    };
}

pub(crate) use control_methods;

impl Button {
    appearance_methods!();
    control_methods!(root);

    pub fn label(mut self, label: impl IntoProp<Arc<str>>) -> Self {
        let label = label.into_prop();
        self.root = self.root.label(label);
        self
    }

    pub fn variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;
        self
    }

    pub fn control_size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    /// Uses a capsule instead of the default concentric silhouette.
    pub fn pill(self) -> Self {
        self.shape(Shape::Capsule)
    }

    /// Adds decorative content before the label and corrects the optical start padding.
    pub fn leading(mut self, leading: impl IntoView) -> Self {
        self.leading = Some(leading.into_view());
        self
    }

    /// Adds decorative content after the label.
    pub fn trailing(mut self, trailing: impl IntoView) -> Self {
        self.trailing = Some(trailing.into_view());
        self
    }

    /// Shows an activity indicator and disables activation while keeping the label in layout.
    pub fn loading(mut self, loading: impl Readable<bool>) -> Self {
        self.loading = Some(Loading {
            disabled: bind(move |read| read.get(loading)),
            opacity: bind(move |read| if read.get(loading) { 0.0 } else { 1.0 }),
            indicator: Box::new(move |primary| loading_indicator(move |read| read.get(loading), primary)),
        });
        self
    }

    /// Styles the visible label independently of the button and its other content.
    pub fn style_label(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.label = self.label.style_patch(&style(StylePatch::default()));
        self
    }

    /// Styles the layout containing the label and its leading and trailing content.
    pub fn style_content(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.content_style = style(self.content_style);
        self
    }

    pub fn haptic(mut self, feedback: impl Into<Option<HapticToken>>) -> Self {
        self.haptic = feedback.into();
        self
    }

    pub fn on_tap(mut self, press: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.has_press = true;
        self.configure(move |element| element.on_tap(press))
    }

    pub fn on_double_press(self, press: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.configure(move |element| element.on_double_press(press))
    }

    pub fn selected(self, selected: impl IntoProp<bool>) -> Self {
        let selected = selected.into_prop();
        self.configure(move |element| element.selected(selected))
    }

    pub fn role(self, role: SemanticRole) -> Self {
        self.configure(move |element| element.semantic_role(role))
    }

    pub fn tooltip(self, tooltip: impl IntoProp<Arc<str>>) -> Self {
        let tooltip = tooltip.into_prop();
        self.configure(move |element| element.tooltip(tooltip))
    }

    pub fn preserve_focus_on_press(self) -> Self {
        self.configure(El::preserve_focus_on_press)
    }

    pub(super) fn configure(mut self, configure: impl FnOnce(El) -> El + 'static) -> Self {
        self.root = self.root.configure(configure);
        self
    }

    /// Resolves the button to its semantic element for typed authoring APIs.
    #[track_caller]
    pub fn build(self) -> El {
        self.build_inner(&|element| element)
    }

    #[track_caller]
    pub(super) fn build_inner(self, decorate: &dyn Fn(El) -> El) -> El {
        let has_leading = self.leading.is_some();
        let mut content = hstack()
            .align(octara::Align::Center)
            .spacing(spacing_steps(2.0))
            .min_width(0)
            .select_none()
            .child(self.leading.map(decorative_content))
            .child(self.label)
            .child(self.trailing.map(decorative_content))
            .style_patch(&self.content_style);
        let mut element = tactile(button_part(hstack().select_none(), self.size, self.variant), None, self.variant == ButtonVariant::Ghost)
            .text_align(TextAlign::Center);
        if has_leading {
            let horizontal = match self.size {
                ControlSize::Small => 2.0,
                ControlSize::Regular => 3.0,
                ControlSize::Large => 4.0,
            };
            element = element.padding_start(spacing_steps(horizontal * 0.8));
        }
        if self.has_press
            && let Some(token) = self.haptic
        {
            element = element.on_tap(move |write| emit_haptic(write, token));
        }
        if let Some(loading) = self.loading {
            content = content.opacity(loading.opacity).animation(Animation::fade(0.14));
            let primary = self.variant == ButtonVariant::Primary;
            if primary {
                element = element.disabled_style(|style| style.opacity(0.85));
            }
            element = element.position(Position::Relative).child((loading.indicator)(primary));
            return self.root.apply(decorate(element)).disabled_when(loading.disabled).child(content);
        }
        self.root.apply(decorate(element)).child(content)
    }
}

fn decorative_content(content: View) -> El {
    hstack().fixed().decorative().child(content)
}

pub(crate) fn tactile(element: El, scale: Option<f32>, asymmetric_hover: bool) -> El {
    element
        .animation(if asymmetric_hover { Animation::fade(0.12) } else { Animation::snappy_with(0.18, 0.0) })
        .for_state(State::PRESSED, move |style| style.style(StyleProp::PressScale(scale)).animation(Animation::ease_out(0.06)))
}

struct Loading {
    disabled: Prop<bool>,
    opacity: Prop<f32>,
    indicator: Box<dyn FnOnce(bool) -> El>,
}

fn loading_indicator(active: impl FnMut(&mut ReadCx<'_>) -> bool + 'static, primary: bool) -> El {
    hstack()
        .position(Position::Absolute)
        .inset(0)
        .align(octara::Align::Center)
        .distribute(octara::Distribute::Center)
        .pointer_events_none()
        .decorative()
        .child(show(active, move |_| {
            let spinner = crate::overlay::spinner::spinner();
            if primary { spinner.indicator_color(ColorToken::OnAccent).track_color(ColorToken::OnAccent.alpha(0.28)) } else { spinner }
        }))
}

impl_styled!(Button);

impl IntoView for Button {
    #[track_caller]
    fn into_view(self) -> View {
        self.build().into_view()
    }

    fn with_component(self, component: Component) -> Self {
        self.configure(move |element| element.with_component(component))
    }
}
