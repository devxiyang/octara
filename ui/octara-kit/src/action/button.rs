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
pub enum Size {
    Sm,
    #[default]
    Md,
    Lg,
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
    size: Size,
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
        label: label.select_none().min_w(0),
        leading: None,
        trailing: None,
        variant: ButtonVariant::Secondary,
        size: Size::Md,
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

        pub fn sm(self) -> Self {
            self.control_size(Size::Sm)
        }

        pub fn md(self) -> Self {
            self.control_size(Size::Md)
        }

        pub fn lg(self) -> Self {
            self.control_size(Size::Lg)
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

    pub fn control_size(mut self, size: Size) -> Self {
        self.size = size;
        self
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
            indicator: loading_indicator(move |read| read.get(loading)),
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

    pub fn on_press(mut self, press: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.has_press = true;
        self.configure(move |element| element.on_press(press))
    }

    pub fn on_double_press(self, press: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.configure(move |element| element.on_double_press(press))
    }

    pub fn selected(self, selected: impl IntoProp<bool>) -> Self {
        let selected = selected.into_prop();
        self.configure(move |element| element.selected(selected))
    }

    pub fn role(self, role: Role) -> Self {
        self.configure(move |element| element.role(role))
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
        let mut content = row()
            .items_center()
            .gap_2()
            .min_w_0()
            .select_none()
            .child(self.leading.map(decorative_content))
            .child(self.label)
            .child(self.trailing.map(decorative_content))
            .style_patch(&self.content_style);
        let mut element = tactile(button_part(row().select_none(), self.size, self.variant)).text_align(TextAlign::Center);
        if has_leading {
            let horizontal = match self.size {
                Size::Sm => 2.0,
                Size::Md => 3.0,
                Size::Lg => 4.0,
            };
            element = element.ps(sp(horizontal * 0.8));
        }
        if self.has_press
            && let Some(token) = self.haptic
        {
            element = element.on_press(move |write| emit_haptic(write, token));
        }
        if let Some(loading) = self.loading {
            content = content.opacity(loading.opacity);
            element = element.position(Position::Relative).child(loading.indicator);
            return self.root.apply(decorate(element)).disabled_when(loading.disabled).child(content);
        }
        self.root.apply(decorate(element)).child(content)
    }
}

fn decorative_content(content: View) -> El {
    row().shrink_0().a11y_hidden().child(content)
}

pub(crate) fn tactile(element: El) -> El {
    static PRESS: Transform3D = Transform3D {
        perspective: None,
        translation: [0.0; 3],
        rotation: [0.0; 3],
        scale: [0.97, 0.97, 1.0],
        origin: TransformOrigin::CENTER,
    };
    element
        .motion_tactile()
        .when(State::PRESSED, |style| style.style(StyleProp::StaticTransform3D(&PRESS)))
        .when(When::ReducedMotion, |style| style.motion_instant().transform_3d(None))
}

struct Loading {
    disabled: Prop<bool>,
    opacity: Prop<f32>,
    indicator: El,
}

fn loading_indicator(active: impl FnMut(&mut ReadCx<'_>) -> bool + 'static) -> El {
    row()
        .position(Position::Absolute)
        .inset(0)
        .items_center()
        .justify_center()
        .pointer_events_none()
        .a11y_hidden()
        .child(show(active, |_| crate::overlay::spinner::spinner()))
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
