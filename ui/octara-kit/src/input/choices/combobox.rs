use super::{
    ComboboxState,
    parts::{PickerParts, combobox_options, picker_methods},
};
use crate::headless::{Choice, core::overlay::AnchorPosition};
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
pub struct Combobox<K, T = Choice, E = ()> {
    root: Root,
    component: Option<Component>,
    state: ComboboxState<K, T>,
    parts: PickerParts<K, T>,
    editor: E,
    popup_editor: Option<EditorFactory>,
    placeholder: Option<String>,
    editor_style: StylePatch,
    trigger_style: StylePatch,
}

#[ui]
pub fn combobox<K: Clone + Eq + Hash + Display + 'static, T: 'static>(state: ComboboxState<K, T>) -> Combobox<K, T> {
    Combobox {
        root: Root::default(),
        component: None,
        state,
        parts: PickerParts::default(),
        editor: (),
        popup_editor: None,
        placeholder: None,
        editor_style: StylePatch::default(),
        trigger_style: StylePatch::default(),
    }
}

impl<K: Clone + Eq + Hash + Display + 'static, T: 'static, E> Combobox<K, T, E> {
    picker_methods!();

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

    fn list(&self, b: &mut BuildCx<'_>, state: ComboboxState<K, T>, label: &str) -> El {
        combobox_options(
            b,
            self.parts.id.as_deref(),
            label,
            state,
            self.parts.virtualized.clone(),
            &self.parts.row_style,
            self.parts.render(state.collection()),
        )
    }
}

impl<K: Clone + Eq + Hash + Display + 'static, T: 'static> Combobox<K, T> {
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
    pub fn editable(self, editor: TextInput) -> Combobox<K, T, TextInput> {
        Combobox {
            root: self.root,
            component: self.component,
            state: self.state,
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
        let trigger = self.parts.trigger(b, &label, self.state.collection(), self.state.selection());
        let trigger = component_part(trigger, self.component);
        let trigger = std::mem::take(&mut self.root).apply(trigger.style_patch(&self.trigger_style));
        let (trigger, trigger_width) = self.parts.popup.anchor(b, trigger);
        self.state.anchored_overlay(trigger, self.parts.popup.placement, self.parts.popup.anchor_target, move |b, state| {
            let editor = match &mut self.popup_editor {
                Some(editor) => editor(b),
                None => input(),
            };
            let editor = test_part(editor_style(editor), self.parts.id.as_deref(), "search")
                .label(KitLocale::get(b).search_label(&label))
                .min_w(0)
                .autofocus();
            let editor = style_editor(editor, self.placeholder.as_deref(), &self.editor_style);
            self.parts.panel(trigger_width).child(state.input(editor)).child(self.list(b, state, &label))
        })
    }
}

impl<K: Clone + Eq + Hash + Display + 'static, T: 'static> Combobox<K, T, TextInput> {
    /// Builds the typed inline editor and attaches its anchored suggestions.
    pub fn build_editor(self, b: &mut BuildCx<'_>) -> TextInput {
        let Self { mut root, component, state, parts, editor, placeholder, editor_style: style, trigger_style, .. } = self;
        let label = parts.label.clone().unwrap_or_else(|| KitLocale::get(b).search.to_owned());
        let editor = test_part(editor_style(editor), parts.id.as_deref(), "").min_w(0).style_patch(&trigger_style);
        let editor = style_editor(editor, placeholder.as_deref(), &style).style_patch(&root.take_style());
        let (editor, trigger_width) = parts.popup.anchor(b, state.input(component_part(editor, component)));
        AnchorPosition::new(parts.popup.placement).with_target(parts.popup.anchor_target).attach(
            editor,
            move |r| state.is_open(r),
            move |b| {
                parts.panel(trigger_width).child(combobox_options(
                    b,
                    parts.id.as_deref(),
                    &label,
                    state,
                    parts.virtualized.clone(),
                    &parts.row_style,
                    parts.render(state.collection()),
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

impl_styled!([K, T, E] Combobox<K, T, E>);

impl<K: Clone + Eq + Hash + Display + 'static, T: 'static> IntoView for Combobox<K, T> {
    fn into_view(self) -> View {
        match &self.parts.id {
            Some(id) => scope(format!("Combobox[{id}]"), move |b| self.build(b)),
            None => scoped(move |b| self.build(b)),
        }
    }

    fn with_component(mut self, component: Component) -> Self {
        self.component.get_or_insert(component);
        self
    }
}

impl<K: Clone + Eq + Hash + Display + 'static, T: 'static> IntoView for Combobox<K, T, TextInput> {
    fn into_view(self) -> View {
        scoped(move |b| self.build_editor(b))
    }

    fn with_component(mut self, component: Component) -> Self {
        self.component.get_or_insert(component);
        self
    }
}
