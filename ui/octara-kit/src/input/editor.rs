//! Shared text-editor defaults and composition.

use crate::TOUCH_TARGET;
use crate::theme::{
    builder::Root,
    parts::{editor_content, input_group_outline},
};
use octara::prelude::*;
use std::sync::Arc;

pub(super) fn text_editor(editor: TextInput, value: Binding<String>) -> TextInput {
    editor.value(value).behavior_first(|behavior| behavior.on_input(move |write, text| write.set(value, text.to_owned())))
}

pub(super) fn editor_group() -> El {
    input_group_outline(hstack())
        .align(octara::Align::Center)
        .min_width(0)
        .for_input_mode(InputMode::Touch, |style| style.min_height(TOUCH_TARGET))
        .padding(octara::Edges::horizontal(spacing_steps(1.0)))
        .corner_radius(RadiusToken::Medium)
        .background(ColorToken::Canvas)
}

pub(super) struct GroupedEditor {
    pub(super) value: Binding<String>,
    pub(super) id: Option<String>,
    label: Option<Prop<Arc<str>>>,
    root: Root<Input>,
}

impl GroupedEditor {
    pub(super) fn new(value: Binding<String>) -> Self {
        Self { value, id: None, label: None, root: Root::default() }
    }

    pub(super) fn label(&mut self, label: impl IntoProp<Arc<str>>) {
        self.label = Some(label.into_prop());
    }

    pub(super) fn configure(&mut self, configure: impl FnOnce(TextInput) -> TextInput + 'static) {
        self.root = std::mem::take(&mut self.root).configure(configure);
    }

    #[track_caller]
    pub(super) fn build(self, default_label: &'static str, defaults: &dyn Fn(TextInput) -> TextInput) -> TextInput {
        let label = self.label.unwrap_or_else(|| default_label.into_prop());
        let editor = text_editor(editor_content(input()).min_width(0), self.value).label(label).grow(1.0).basis(0.0);
        let editor = self.root.apply(defaults(editor));
        match self.id {
            Some(id) => editor.test_id(id),
            None => editor,
        }
    }
}

macro_rules! text_editor_methods {
    () => {
        pub fn label(self, label: impl IntoProp<::std::sync::Arc<str>>) -> Self {
            self.configure_editor(|editor| editor.label(label))
        }

        pub fn test_id(self, id: impl IntoProp<::std::sync::Arc<str>>) -> Self {
            self.configure_editor(|editor| editor.test_id(id))
        }

        pub fn placeholder(self, placeholder: impl IntoProp<::std::sync::Arc<str>>) -> Self {
            self.configure_editor(|editor| editor.placeholder(placeholder))
        }

        pub fn autofocus(self) -> Self {
            self.configure_editor(TextInput::autofocus)
        }

        pub fn disabled(self, disabled: impl IntoProp<bool>) -> Self {
            self.configure_editor(|editor| editor.disabled(disabled))
        }

        pub fn secure(self, secure: impl IntoProp<bool>) -> Self {
            self.configure_editor(|editor| editor.secure(secure))
        }

        pub fn submit_on_enter(self) -> Self {
            self.configure_editor(TextInput::submit_on_enter)
        }

        /// Runs after the editor binding has been updated.
        pub fn on_input(self, input: impl Fn(&mut WriteCx<'_>, &str) + 'static) -> Self {
            self.configure_editor(|editor| editor.on_input(input))
        }

        pub fn on_submit(self, submit: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
            self.configure_editor(|editor| editor.on_submit(submit))
        }

        pub fn on_blur(self, blur: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
            self.configure_editor(|editor| editor.on_blur(blur))
        }

        pub fn on_focus(self, focus: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
            self.configure_editor(|editor| editor.on_focus(focus))
        }

        pub fn on_command(self, name: impl Into<::std::sync::Arc<str>>, action: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
            self.configure_editor(|editor| editor.on_command(name, action))
        }
    };
}

pub(super) use text_editor_methods;

macro_rules! grouped_editor_methods {
    () => {
        pub fn input_id(mut self, id: impl Into<String>) -> Self {
            self.editor.id = Some(id.into());
            self
        }

        pub fn label(mut self, label: impl IntoProp<::std::sync::Arc<str>>) -> Self {
            self.editor.label(label);
            self
        }

        pub fn placeholder(self, placeholder: impl IntoProp<::std::sync::Arc<str>>) -> Self {
            let placeholder = placeholder.into_prop();
            self.configure_editor(move |editor| editor.placeholder(placeholder))
        }

        pub fn autofocus(self) -> Self {
            self.configure_editor(TextInput::autofocus)
        }

        pub fn test_id(mut self, id: impl IntoProp<::std::sync::Arc<str>>) -> Self {
            let id = id.into_prop();
            self.root = self.root.configure(move |element| element.test_id(id));
            self
        }

        pub fn disabled(mut self, disabled: impl IntoProp<bool>) -> Self {
            let disabled = disabled.into_prop();
            self.root = self.root.configure(move |element| element.disabled(disabled));
            self
        }

        pub fn on_submit(self, submit: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
            self.configure_editor(move |editor| editor.on_submit(submit))
        }

        pub fn on_input(self, input: impl Fn(&mut WriteCx<'_>, &str) + 'static) -> Self {
            self.configure_editor(move |editor| editor.on_input(input))
        }

        /// Styles the editor within the composite field.
        pub fn style_input(self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
            let style = style(StylePatch::default());
            self.configure_editor(move |editor| editor.style_patch(&style))
        }

        /// Configures the underlying editor, including platform input traits.
        pub fn configure_editor(mut self, configure: impl FnOnce(TextInput) -> TextInput + 'static) -> Self {
            self.editor.configure(configure);
            self
        }
    };
}

pub(super) use grouped_editor_methods;
