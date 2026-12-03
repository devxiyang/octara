use super::FormState;
use crate::input::forms::{Field, FieldInfo};
use octara::prelude::*;

/// A field that also presents validation errors from its form controller.
#[must_use]
pub struct ValidatedField {
    field: Field,
    state: FormState,
}

#[ui]
pub fn form_field(state: FormState) -> ValidatedField {
    ValidatedField { state, field: Field::new("") }
}

impl ValidatedField {
    /// Sets the ID used by the matching field declaration.
    pub fn test_id(mut self, id: impl Into<String>) -> Self {
        self.field = self.field.test_id(id);
        self
    }

    pub fn label(mut self, label: impl IntoProp<String>) -> Self {
        self.field = self.field.label(label);
        self
    }

    pub fn control<C>(mut self, control: El<C>) -> Self
    where
        El<C>: IntoView + 'static,
    {
        self.field = self.field.control(control);
        self
    }

    pub fn info(mut self, info: impl IntoProp<FieldInfo>) -> Self {
        self.field = self.field.info(info);
        self
    }

    pub fn build(self, b: &mut BuildCx<'_>) -> El {
        self.field.with_form(self.state).build(b)
    }
}

impl Styled for ValidatedField {
    fn push_styles(mut self, properties: &[StyleProp]) -> Self {
        self.field = self.field.push_styles(properties);
        self
    }
}

impl IntoView for ValidatedField {
    fn into_view(self) -> View {
        scoped(move |b| self.build(b))
    }

    fn with_component(mut self, component: Component) -> Self {
        self.field = self.field.with_component(component);
        self
    }
}
