//! Search editors with a localized prompt and clear action.

use super::editor::{GroupedEditor, editor_group, grouped_editor_methods};
use crate::icons;
use crate::{
    KitLocale,
    action::icon_button::icon_button,
    theme::builder::{Root, impl_styled},
};
use octara::prelude::*;

/// A search editor with Enter submission and a clear button when its query is nonempty.
/// `.input_id("query")` names the editor and sets `"query-clear"` on its clear button.
#[must_use]
pub struct SearchField {
    root: Root,
    editor: GroupedEditor,
}

/// Creates a controlled search field.
#[ui]
#[track_caller]
pub fn search_field(value: Binding<String>) -> SearchField {
    SearchField { root: Root::default(), editor: GroupedEditor::new(value) }
}

impl SearchField {
    grouped_editor_methods!();

    #[track_caller]
    pub fn build(self, build: &mut BuildCx<'_>) -> El {
        let locale = KitLocale::get(build);
        let value = self.editor.value;
        let input_id = self.editor.id.clone();
        let has_query = build.memo(move |read| read.with(value, |query| !query.is_empty()));
        let editor = self.editor.build(locale.search, &|editor| editor.placeholder(locale.search).submit_on_enter());
        let (editor, focus_id) = match input_id.as_ref() {
            Some(id) => (editor, id.clone()),
            None => {
                let id = format!("octara-search-{:?}", has_query.id());
                (editor.id(id.clone()), id)
            }
        };
        let clear_id = input_id.map(|id| format!("{id}-clear"));
        let clear = show(
            move |read| read.get(has_query),
            move |_| {
                let focus_id = focus_id.clone();
                let button =
                    icon_button(icons::X).label(locale.clear_search).transition(Transition::scale(0.7)).preserve_focus_on_press().on_tap(
                        move |write| {
                            write.set(value, String::new());
                            write.focus(&focus_id);
                        },
                    );
                match clear_id.as_deref() {
                    Some(id) => button.test_id(id),
                    None => button,
                }
            },
        );
        self.root.apply(
            editor_group()
                .shape(Shape::Capsule)
                .child(
                    icon(icons::MAGNIFYING_GLASS.into())
                        .padding_start(spacing_steps(1.0))
                        .fixed()
                        .foreground(ColorToken::LabelSecondary)
                        .size(spacing_steps(4.0))
                        .a11y_hidden(),
                )
                .child(editor)
                .child(clear),
        )
    }
}

impl_styled!(SearchField);

impl IntoView for SearchField {
    #[track_caller]
    fn into_view(self) -> View {
        scoped(move |build| self.build(build))
    }

    fn with_component(mut self, component: Component) -> Self {
        self.root = self.root.configure(move |element| element.with_component(component));
        self
    }
}
