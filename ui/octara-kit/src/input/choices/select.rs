use super::{
    ListboxState, SelectSearch,
    parts::{PickerParts, picker_list, picker_methods, search_options, styled_options},
};
use crate::headless::{core::collection::Choice, core::overlay::AnchorPosition};
use crate::{
    KitLocale,
    input::test_part,
    overlay::popover::PopupOptions,
    theme::{
        builder::{Root, impl_styled},
        parts::editor_style,
    },
};
use octara::prelude::*;
use std::{fmt::Display, hash::Hash};

type EditorFactory = Box<dyn FnMut(&mut BuildCx<'_>) -> TextInput>;

/// A searchable anchored picker with a button trigger or an inline editor.
#[must_use]
pub struct Select<K, T = Choice, E = ()> {
    root: Root,
    component: Option<Component>,
    source: SelectSource<K, T>,
    searchable: bool,
    parts: PickerParts<K, T>,
    editor: E,
    popup_editor: Option<EditorFactory>,
    placeholder: Option<String>,
    editor_style: StylePatch,
    trigger_style: StylePatch,
}

/// The collection and selection behind a select control.
pub enum SelectSource<K, T> {
    List(ListboxState<K, T>),
    Search(SelectSearch<K, T>),
}

impl<K, T> From<ListboxState<K, T>> for SelectSource<K, T> {
    fn from(state: ListboxState<K, T>) -> Self {
        Self::List(state)
    }
}

impl<K, T> From<SelectSearch<K, T>> for SelectSource<K, T> {
    fn from(state: SelectSearch<K, T>) -> Self {
        Self::Search(state)
    }
}

#[ui]
pub fn select<K: Clone + Eq + Hash + Display + 'static, T: 'static>(source: impl Into<SelectSource<K, T>>) -> Select<K, T> {
    let source = source.into();
    let searchable = matches!(source, SelectSource::Search(_));
    Select {
        root: Root::default(),
        component: None,
        source,
        searchable,
        parts: PickerParts::default(),
        editor: (),
        popup_editor: None,
        placeholder: None,
        editor_style: StylePatch::default(),
        trigger_style: StylePatch::default(),
    }
}

impl<K: Clone + Eq + Hash + Display + 'static, T: 'static, E> Select<K, T, E> {
    picker_methods!();

    pub fn searchable(mut self, enabled: bool) -> Self {
        self.searchable = enabled;
        self
    }

    pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    pub fn style_editor(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.editor_style = style(self.editor_style);
        self
    }

    pub fn style_trigger(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.trigger_style = style(self.trigger_style);
        self
    }

    fn list(&self, b: &mut BuildCx<'_>, state: SelectSearch<K, T>, label: &str) -> El {
        search_options(
            b,
            self.parts.id.as_deref(),
            label,
            state,
            self.parts.virtualized.clone(),
            &self.parts.row_style,
            self.parts.render(state.collection(), state.selection()),
        )
    }
}

impl<K: Clone + Eq + Hash + Display + 'static, T: 'static> Select<K, T> {
    pub fn trigger(mut self, trigger: impl FnOnce(ReadSignal<String>) -> El + 'static) -> Self {
        self.parts.trigger = Some(Box::new(trigger));
        self
    }

    /// Builds the editor each time the button's popup opens.
    pub fn editor(mut self, editor: impl FnMut(&mut BuildCx<'_>) -> TextInput + 'static) -> Self {
        self.popup_editor = Some(Box::new(editor));
        self
    }

    /// Uses a caller-authored inline editor as the popup anchor.
    /// Name the editor on the element. The builder's label names the suggestion list.
    pub fn editable(self, editor: TextInput) -> Select<K, T, TextInput> {
        Select {
            root: self.root,
            component: self.component,
            source: self.source,
            searchable: true,
            parts: self.parts,
            editor,
            popup_editor: None,
            placeholder: self.placeholder,
            editor_style: self.editor_style,
            trigger_style: self.trigger_style,
        }
    }

    pub fn build(mut self, b: &mut BuildCx<'_>) -> El {
        let label = self.parts.label.take().unwrap_or_else(|| KitLocale::get(b).value.to_owned());
        let (collection, selection) = match &self.source {
            SelectSource::List(state) => (state.collection(), state.selection()),
            SelectSource::Search(state) => (state.collection(), state.selection()),
        };
        let trigger = self.parts.trigger(b, &label, collection, selection);
        let trigger = component_part(trigger, self.component);
        let trigger = std::mem::take(&mut self.root).apply(trigger.style_patch(&self.trigger_style));
        let (trigger, trigger_width) = self.parts.popup.anchor(b, trigger);
        if !self.searchable {
            let state = match self.source {
                SelectSource::List(state) => state,
                SelectSource::Search(_) => ListboxState::with_collection(b, collection, selection),
            };
            let parts = self.parts;
            return AnchorPosition::new(parts.popup.placement).with_target(parts.popup.anchor_target).attach(
                state.button(trigger).semantic_role(SemanticRole::Select),
                move |r| state.is_open(r),
                move |b| {
                    let id = parts.id.as_deref();
                    let list = picker_list(id, &label);
                    let render = styled_options(id, collection, &parts.row_style, parts.render(collection, selection));
                    let list = match &parts.virtualized {
                        Some(options) => state.virtual_options(b, list, options.clone(), render),
                        None => state.options(list, render),
                    };
                    parts.panel(trigger_width).child(list)
                },
            );
        }
        let state = match self.source {
            SelectSource::List(list) => SelectSearch::with_list(b, list, String::new()),
            SelectSource::Search(state) => state,
        };
        state.anchored_overlay(trigger, self.parts.popup.placement, self.parts.popup.anchor_target, move |b, state| {
            let editor = match &mut self.popup_editor {
                Some(editor) => editor(b),
                None => input(),
            };
            let editor = test_part(editor_style(editor), self.parts.id.as_deref(), "search")
                .label(KitLocale::get(b).search_label(&label))
                .min_width(0)
                .autofocus();
            let editor = style_editor(editor, self.placeholder.as_deref(), &self.editor_style);
            self.parts.panel(trigger_width).child(state.input(editor)).child(self.list(b, state, &label))
        })
    }
}

impl<K: Clone + Eq + Hash + Display + 'static, T: 'static> Select<K, T, TextInput> {
    /// Builds the typed inline editor and attaches its anchored suggestions.
    pub fn build_editor(self, b: &mut BuildCx<'_>) -> TextInput {
        let Self { mut root, component, source, parts, editor, placeholder, editor_style: style, trigger_style, .. } = self;
        let state = match source {
            SelectSource::List(list) => SelectSearch::with_list(b, list, String::new()),
            SelectSource::Search(state) => state,
        };
        let label = parts.label.clone().unwrap_or_else(|| KitLocale::get(b).search.to_owned());
        let editor = test_part(editor_style(editor), parts.id.as_deref(), "").min_width(0).style_patch(&trigger_style);
        let editor = style_editor(editor, placeholder.as_deref(), &style).style_patch(&root.take_style());
        let (editor, trigger_width) = parts.popup.anchor(b, state.input(component_part(editor, component)));
        AnchorPosition::new(parts.popup.placement).with_target(parts.popup.anchor_target).attach(
            editor,
            move |r| state.is_open(r),
            move |b| {
                parts.panel(trigger_width).child(search_options(
                    b,
                    parts.id.as_deref(),
                    &label,
                    state,
                    parts.virtualized.clone(),
                    &parts.row_style,
                    parts.render(state.collection(), state.selection()),
                ))
            },
        )
    }
}

fn component_part<C>(element: El<C>, component: Option<Component>) -> El<C> {
    match component {
        Some(component) => element.with_component(component),
        None => element,
    }
}

fn style_editor(editor: TextInput, placeholder: Option<&str>, style: &StylePatch) -> TextInput {
    let editor = match placeholder {
        Some(placeholder) => editor.placeholder(placeholder.to_owned()),
        None => editor,
    };
    editor.style_patch(style)
}

impl_styled!([K, T, E] Select<K, T, E>);

impl<K: Clone + Eq + Hash + Display + 'static, T: 'static> IntoView for Select<K, T> {
    fn into_view(self) -> View {
        match &self.parts.id {
            Some(id) => scope(format!("Select[{id}]"), move |b| self.build(b)),
            None => scoped(move |b| self.build(b)),
        }
    }

    fn with_component(mut self, component: Component) -> Self {
        self.component.get_or_insert(component);
        self
    }
}

impl<K: Clone + Eq + Hash + Display + 'static, T: 'static> IntoView for Select<K, T, TextInput> {
    fn into_view(self) -> View {
        scoped(move |b| self.build_editor(b))
    }

    fn with_component(mut self, component: Component) -> Self {
        self.component.get_or_insert(component);
        self
    }
}
