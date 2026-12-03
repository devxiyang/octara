//! Text and editor builders, selection, and clipboard formatting.

use super::super::{
    behavior::Handler,
    prop::{IntoProp, Prop},
    text::{IntoText, TextContent},
};
use super::{Content, CopySelection, EditorContent, El, HotProps, RareProps, TextInput, element};
use octara_core::model::{
    input::CopyFormat,
    text::{AutoCapitalize, Autocorrect, KeyboardType, ReturnKeyType, TextContentType},
};
use octara_core::runtime::{Binding, ReadCx, Signal, WriteCx, window::CopiedText};
use octara_core::tree::{
    NodeFlags,
    editor::{EditorBackend, EditorRichText, EditorState},
    tables::HandlerKind,
};
use std::sync::Arc;

impl RareProps {
    prop_setters! {
        set_text_reveal(Prop<Option<octara_core::model::motion::TextReveal>>) => text_reveal,
        set_copy_selection(CopySelection) => copy_selection,
    }
}

impl HotProps {
    fn editor(&mut self) -> &mut EditorContent {
        match &mut self.content {
            Content::Editor(editor) => editor,
            _ => unreachable!("text input builders contain editors"),
        }
    }

    fn set_selectable(&mut self, enabled: bool) {
        self.set_flag(NodeFlags::SELECT_REGION, enabled);
        self.set_flag(NodeFlags::SELECT_NONE, !enabled);
    }
}

impl EditorContent {
    prop_setters! {
        set_value(Prop<String>) => value,
        set_rich(Prop<EditorRichText>) => rich,
        set_placeholder(Prop<Arc<str>>) => placeholder,
        set_secure(Prop<bool>) => secure,
    }
}

#[track_caller]
pub fn text(value: impl IntoText) -> El {
    text_content(value.into_text())
}

#[inline(never)]
#[track_caller]
fn text_content(value: TextContent) -> El {
    element(Content::Text(value))
}

#[track_caller]
pub fn input() -> TextInput {
    element(Content::Editor(EditorContent {
        slot: Box::default(),
        value: None,
        rich: None,
        backend: None,
        placeholder: None,
        secure: None,
        composing: None,
        editor_state: None,
    }))
    .focusable()
}

#[track_caller]
pub fn textarea() -> TextInput {
    let mut input = input();
    let editor = input.props.editor();
    editor.slot.multiline = true;
    editor.slot.rows = (2, 8);
    input
}

impl<C> El<C> {
    /// Start a selection region, or exclude this element's subtree from text selection.
    pub fn selectable(mut self, enabled: bool) -> Self {
        self.props.set_selectable(enabled);
        self
    }

    pub fn select_none(self) -> Self {
        self.selectable(false)
    }

    /// Sets the paint-time reveal frontier on a text element.
    pub fn text_reveal(mut self, value: impl IntoProp<Option<octara_core::model::motion::TextReveal>>) -> Self {
        self.props.rare_mut().set_text_reveal(value.into_prop());
        self
    }

    /// Formats a selection inside this selectable element. Return `None` for its plain text.
    pub fn copy_selection_with(mut self, format: impl Fn(&mut ReadCx<'_>, &[CopiedText]) -> Option<String> + 'static) -> Self {
        self.props.rare_mut().set_copy_selection(Box::new(format));
        self
    }

    /// Registers a clipboard representation offered by the selection context menu.
    pub fn copy_format(mut self, kind: CopyFormat, format: impl Fn(&mut ReadCx<'_>, &[CopiedText]) -> Option<String> + 'static) -> Self {
        self.props.rare_mut().copy_formats.push((kind, Box::new(format)));
        self
    }
}

impl TextInput {
    /// Publishes whether this editor currently has marked input-method text.
    pub fn observe_composition(mut self, signal: Signal<bool>) -> Self {
        self.props.editor().composing = Some(signal);
        self
    }

    /// Publishes the current focused, nonsecure editor's selection and revision.
    pub fn observe_editor(mut self, signal: Signal<Option<EditorState>>) -> Self {
        self.props.editor().editor_state = Some(signal);
        self
    }

    pub fn value(mut self, value: impl IntoProp<String>) -> Self {
        let value = value.into_prop();
        self.props.editor().set_value(value);
        self
    }

    /// Applies rich styling, inline objects and atomic token ranges to the editor value.
    pub fn rich_text(mut self, rich: impl IntoProp<EditorRichText>) -> Self {
        let rich = rich.into_prop();
        self.props.editor().set_rich(rich);
        self
    }

    /// Sets the fallback presentation backend for this input.
    /// A scoped `Arc<dyn EditorBackend>` can supply its own presentation.
    pub fn editor_backend(mut self, backend: Arc<dyn EditorBackend>) -> Self {
        self.props.editor().backend = Some(backend);
        self
    }

    /// Use the same model to publish editor text and accept edits.
    pub fn bind_value(self, binding: impl Into<Binding<String>>) -> Self {
        let binding = binding.into();
        self.value(binding).on_input(move |write, text| write.set(binding, text.to_owned()))
    }

    pub fn placeholder(mut self, value: impl IntoProp<Arc<str>>) -> Self {
        let value = value.into_prop();
        self.props.editor().set_placeholder(value);
        self
    }

    pub fn secure(mut self, secure: impl IntoProp<bool>) -> Self {
        let secure = secure.into_prop();
        self.props.editor().set_secure(secure);
        self
    }

    /// Sets the preferred soft keyboard layout.
    pub fn keyboard_type(mut self, keyboard_type: KeyboardType) -> Self {
        self.props.editor().slot.input_traits.keyboard_type = keyboard_type;
        self
    }

    /// Sets the soft keyboard's return key label or icon.
    pub fn return_key(mut self, return_key: ReturnKeyType) -> Self {
        self.props.editor().slot.input_traits.return_key = return_key;
        self
    }

    /// Hints what kind of value to autofill.
    pub fn content_type(mut self, content_type: TextContentType) -> Self {
        self.props.editor().slot.input_traits.content_type = content_type;
        self
    }

    /// Sets how the soft keyboard capitalizes text as the user types.
    pub fn autocapitalize(mut self, autocapitalize: AutoCapitalize) -> Self {
        self.props.editor().slot.input_traits.autocapitalize = Some(autocapitalize);
        self
    }

    /// Controls whether the platform may autocorrect text as the user types.
    pub fn autocorrect(mut self, enabled: bool) -> Self {
        self.props.editor().slot.input_traits.autocorrect = if enabled { Autocorrect::On } else { Autocorrect::Off };
        self
    }

    pub fn rows(mut self, min: u16, max: u16) -> Self {
        self.props.editor().slot.rows = (min.max(1), max.max(min).max(1));
        self
    }

    pub fn submit_on_enter(mut self) -> Self {
        self.props.editor().slot.submit_on_enter = true;
        self
    }

    pub fn on_input(self, f: impl Fn(&mut WriteCx<'_>, &str) + 'static) -> Self {
        self.handler(Handler::Input(Box::new(f)))
    }

    pub fn on_submit(self, f: impl Fn(&mut WriteCx<'_>) + 'static) -> Self {
        self.handler(Handler::Action(HandlerKind::Submit, Box::new(f)))
    }
}
