//! Secure editors with a reveal control.

use super::editor::{GroupedEditor, editor_group, grouped_editor_methods};
use crate::icons;
use crate::{
    KitLocale,
    action::icon_button::icon_target,
    theme::builder::{Root, impl_styled},
};
use octara::prelude::*;

/// A secure editor whose reveal button toggles masking on the same input.
/// `.input_id("password")` names the editor and sets `"password-reveal"` on its toggle.
#[must_use]
pub struct SecureField {
    root: Root,
    editor: GroupedEditor,
}

/// Creates a password editor. Supply its accessible name with `.label(...)`.
#[ui]
#[track_caller]
pub fn secure_field(value: Binding<String>) -> SecureField {
    SecureField { root: Root::default(), editor: GroupedEditor::new(value) }
}

impl SecureField {
    grouped_editor_methods!();

    #[track_caller]
    pub fn build(self, build: &mut BuildCx<'_>) -> El {
        let locale = KitLocale::get(build);
        let revealed = build.signal(false);
        let reveal_label = move |read: &mut ReadCx<'_>| if read.get(revealed) { locale.hide_password } else { locale.show_password };
        let mut reveal = icon_target()
            .label(bind(move |read| reveal_label(read).to_owned()))
            .tooltip(bind(move |read| reveal_label(read).to_owned()))
            .selected(revealed)
            .preserve_focus_on_press()
            .child(keyed(
                move |read| read.get(revealed),
                |_, visible| {
                    let glyph = if *visible { icons::EYE_SLASH } else { icons::EYE };
                    icon(glyph.into()).decorative()
                },
            ))
            .on_tap(move |write| write.update(revealed, |visible| *visible = !*visible));
        if let Some(id) = self.editor.id.as_ref() {
            reveal = reveal.test_id(format!("{id}-reveal"));
        }
        let editor = self
            .editor
            .build("Password", &|editor| editor.content_type(TextContentType::Password))
            .sensitive()
            .secure(move |read: &mut ReadCx<'_>| !read.get(revealed));
        self.root.apply(editor_group().child(editor).child(reveal))
    }
}

impl_styled!(SecureField);

impl IntoView for SecureField {
    #[track_caller]
    fn into_view(self) -> View {
        scoped(move |build| self.build(build))
    }

    fn with_component(mut self, component: Component) -> Self {
        self.root = self.root.configure(move |element| element.with_component(component));
        self
    }
}
