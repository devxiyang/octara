use crate::headless::{input::field as headless, input::field::FieldsetState};
use crate::{
    input::test_part,
    theme::{
        builder::{Root, impl_styled},
        parts::{SurfaceChrome, surface_chrome},
    },
};
use octara::prelude::*;

type BuildContent = Box<dyn FnOnce(&mut BuildCx<'_>) -> View>;

/// A group of fields with an accessible legend and shared disabled state.
#[must_use]
pub struct FormSection {
    root: Root,
    id: Option<String>,
    legend: El,
    disabled: Prop<bool>,
    content: BuildContent,
}

#[ui]
pub fn form_section(legend: impl IntoText) -> FormSection {
    FormSection { root: Root::default(), id: None, legend: text(legend), disabled: false.into_prop(), content: Box::new(|_| View::empty()) }
}

impl FormSection {
    pub fn test_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn disabled(mut self, disabled: impl IntoProp<bool>) -> Self {
        self.disabled = disabled.into_prop();
        self
    }

    /// Builds the fieldset's descendants with its disabled state in context.
    pub fn content<V: IntoView + 'static>(mut self, content: impl FnOnce(&mut BuildCx<'_>) -> V + 'static) -> Self {
        self.content = Box::new(move |b| content(b).into_view());
        self
    }

    pub fn build(self, b: &mut BuildCx<'_>) -> El {
        let Self { root, id, legend, disabled, content } = self;
        let state = FieldsetState::new(b, disabled);
        let legend = test_part(state.legend(legend), id.as_deref(), "legend").font_weight(600).foreground(ColorToken::Label);
        let frame = test_part(surface_chrome(vstack(), SurfaceChrome::Solid, Elevation::Subtle), id.as_deref(), "")
            .min_width(0)
            .spacing(spacing_steps(3.0))
            .padding(spacing_steps(4.0))
            .corner_radius(RadiusToken::Large)
            .child(legend);
        root.apply(headless::fieldset(frame, state, content))
    }
}

impl_styled!(FormSection);

impl IntoView for FormSection {
    fn into_view(self) -> View {
        scoped(move |b| self.build(b))
    }

    fn with_component(mut self, component: Component) -> Self {
        self.root = self.root.configure(move |element| element.with_component(component));
        self
    }
}
