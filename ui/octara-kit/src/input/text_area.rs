//! Themed multiline editors.

use super::editor::{text_editor, text_editor_methods};
use crate::theme::parts::editor_style;
use octara::prelude::*;

/// A multiline editor controlled by its text binding.
#[must_use]
pub struct TextArea {
    editor: TextInput,
}

/// Creates a bound multiline editor.
#[ui]
#[track_caller]
pub fn text_area(value: Binding<String>) -> TextArea {
    TextArea { editor: text_editor(editor_style(textarea()), value) }
}

impl TextArea {
    text_editor_methods!();

    /// Lets the enclosing input group supply the surface, border and focus ring.
    pub fn plain(self) -> Self {
        self.configure_editor(|editor| editor.background(Color::TRANSPARENT).border(0).ring(0))
    }

    /// Sets the minimum and maximum visible row counts.
    pub fn rows(self, min: u16, max: u16) -> Self {
        self.configure_editor(|editor| editor.rows(min, max))
    }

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

impl Styled for TextArea {
    fn push_styles(self, properties: &[StyleProp]) -> Self {
        self.configure_editor(|editor| editor.push_styles(properties))
    }
}

impl IntoView for TextArea {
    fn into_view(self) -> View {
        self.build().into_view()
    }

    fn with_component(mut self, component: Component) -> Self {
        self.editor = self.editor.with_component(component);
        self
    }
}
