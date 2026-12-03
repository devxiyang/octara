use crate::theme::{
    builder::{Root, impl_styled},
    parts::editor_style,
};
use octara::{prelude::*, view::Input};
use octara_headless::{Control, NumberFieldState, core::numeric::Range};
use std::sync::Arc;

/// A numeric editor that commits finite drafts on Enter or blur.
#[must_use]
pub struct NumberField {
    root: Root<Input>,
    value: Control<String>,
    editor: TextInput,
    min: f64,
    max: f64,
    step: f64,
}

#[ui]
pub fn number_field(value: impl Into<Control<String>>) -> NumberField {
    NumberField {
        root: Root::default(),
        value: value.into(),
        editor: input(),
        min: f64::from(i32::MIN),
        max: f64::from(i32::MAX),
        step: 1.0,
    }
}

impl NumberField {
    pub fn range(mut self, min: f64, max: f64) -> Self {
        self.min = min;
        self.max = max;
        self
    }

    pub fn step(mut self, step: f64) -> Self {
        self.step = step;
        self
    }

    /// Supplies the editor that receives number field behavior.
    pub fn editor(mut self, editor: TextInput) -> Self {
        self.editor = editor;
        self
    }

    pub fn test_id(mut self, id: impl Into<String>) -> Self {
        let id = id.into();
        self.root = self.root.configure(move |el| el.test_id(id));
        self
    }

    pub fn label(mut self, label: impl IntoProp<Arc<str>>) -> Self {
        let label = label.into_prop();
        self.root = self.root.configure(move |el| el.label(label));
        self
    }

    pub fn placeholder(mut self, placeholder: impl IntoProp<Arc<str>>) -> Self {
        let placeholder = placeholder.into_prop();
        self.root = self.root.configure(move |el| el.placeholder(placeholder));
        self
    }

    pub fn disabled(mut self, disabled: impl IntoProp<bool>) -> Self {
        let disabled = disabled.into_prop();
        self.root = self.root.configure(move |el| el.disabled(disabled));
        self
    }

    pub fn on_submit(mut self, callback: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.root = self.root.configure(move |el| el.on_submit(callback));
        self
    }

    pub fn on_blur(mut self, callback: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.root = self.root.configure(move |el| el.on_blur(callback));
        self
    }

    /// Builds the typed editor for a caller that needs to attach editor-specific behavior.
    pub fn build(self, b: &mut BuildCx<'_>) -> TextInput {
        let state = NumberFieldState::new(b, self.value, Range::new(self.min, self.max, self.step));
        let editor = editor_style(self.editor).min_w(0).tabular_nums(true);
        self.root.apply(state.input(editor))
    }
}

impl_styled!(NumberField);

impl IntoView for NumberField {
    fn into_view(self) -> View {
        scoped(move |b| self.build(b))
    }

    fn with_component(mut self, component: Component) -> Self {
        self.root = self.root.configure(move |element| element.with_component(component));
        self
    }
}
