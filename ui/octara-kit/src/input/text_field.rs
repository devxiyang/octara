//! Themed single-line editors.

use super::editor::{text_editor, text_editor_methods};
use crate::theme::parts::editor_style;
use octara::prelude::*;

/// A single-line editor controlled by its text binding.
#[must_use]
pub struct TextField {
    editor: TextInput,
}

/// Creates a bound single-line editor.
#[ui]
#[track_caller]
pub fn text_field(value: Binding<String>) -> TextField {
    TextField { editor: text_editor(editor_style(input()), value) }
}

impl TextField {
    text_editor_methods!();

    /// Configures the underlying editor, including platform input traits.
    pub fn configure_editor(mut self, configure: impl FnOnce(TextInput) -> TextInput) -> Self {
        self.editor = configure(self.editor);
        self
    }

    /// Resolves the builder to a typed editor for compositing into fields or forms.
    pub fn build(self) -> TextInput {
        self.editor
    }
}

impl Styled for TextField {
    fn push_styles(self, properties: &[StyleProp]) -> Self {
        self.configure_editor(|editor| editor.push_styles(properties))
    }
}

impl IntoView for TextField {
    fn into_view(self) -> View {
        self.build().into_view()
    }

    fn with_component(mut self, component: Component) -> Self {
        self.editor = self.editor.with_component(component);
        self
    }
}
