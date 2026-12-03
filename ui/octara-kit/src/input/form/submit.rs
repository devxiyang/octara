use super::FormState;
use crate::{
    action::button::{ButtonVariant, Size},
    theme::{
        builder::{Root, impl_styled},
        parts::button_part,
    },
};
use octara::prelude::*;

/// A submit button that runs its handler after all form validation succeeds.
#[must_use]
pub struct FormSubmit<F = fn(&mut WriteCx<'_>)> {
    root: Root,
    state: FormState,
    content: El,
    on_valid: F,
}

#[ui]
pub fn form_submit(state: FormState) -> FormSubmit {
    let on_valid: fn(&mut WriteCx<'_>) = |_| {};
    FormSubmit { root: Root::default(), state, content: row(), on_valid }
}

impl<F> FormSubmit<F> {
    pub fn content(mut self, content: El) -> Self {
        self.content = content;
        self
    }

    pub fn test_id(mut self, id: impl Into<String>) -> Self {
        let id = id.into();
        self.root = self.root.configure(move |el| el.test_id(id));
        self
    }

    pub fn on_valid<G: Fn(&mut WriteCx<'_>) + Clone + 'static>(self, on_valid: G) -> FormSubmit<G> {
        FormSubmit { root: self.root, state: self.state, content: self.content, on_valid }
    }
}

impl<F: Fn(&mut WriteCx<'_>) + Clone + 'static> FormSubmit<F> {
    pub fn build(self) -> El {
        let Self { root, state, content, on_valid } = self;
        let button = button_part(content, Size::Md, ButtonVariant::Primary);
        root.apply(state.submit_button(button, on_valid))
    }
}

impl_styled!([F] FormSubmit<F>);

impl<F: Fn(&mut WriteCx<'_>) + Clone + 'static> IntoView for FormSubmit<F> {
    fn into_view(self) -> View {
        self.build().into_view()
    }

    fn with_component(mut self, component: Component) -> Self {
        self.root = self.root.configure(move |element| element.with_component(component));
        self
    }
}
