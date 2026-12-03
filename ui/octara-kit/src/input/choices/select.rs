use super::{
    ListboxState,
    parts::{PickerParts, picker_list, picker_methods, styled_options},
};
use crate::headless::{Choice, core::overlay::AnchorPosition};
use crate::{
    KitLocale,
    overlay::popover::PopupOptions,
    theme::builder::{Root, impl_styled},
};
use octara::prelude::*;
use std::{fmt::Display, hash::Hash};

/// An anchored select whose controller owns keyboard navigation and selection.
#[must_use]
pub struct Select<K, T = Choice> {
    root: Root,
    state: ListboxState<K, T>,
    parts: PickerParts<K, T>,
}

#[ui]
pub fn select<K: Clone + Eq + Hash + Display + 'static, T: 'static>(state: ListboxState<K, T>) -> Select<K, T> {
    Select { root: Root::default(), state, parts: PickerParts::default() }
}

impl<K: Clone + Eq + Hash + Display + 'static, T: 'static> Select<K, T> {
    picker_methods!();

    /// Replaces the trigger and supplies its tracked selected caption.
    pub fn trigger(mut self, trigger: impl FnOnce(ReadSignal<String>) -> El + 'static) -> Self {
        self.parts.trigger = Some(Box::new(trigger));
        self
    }

    pub fn build(self, b: &mut BuildCx<'_>) -> El {
        let Self { root, state, mut parts } = self;
        let label = parts.label.take().unwrap_or_else(|| KitLocale::get(b).value.to_owned());
        let collection = state.collection();
        let trigger = parts.trigger(b, &label, collection, state.selection());
        let trigger = root.apply(state.button(trigger).role(Role::ComboBox));
        let (trigger, trigger_width) = parts.popup.anchor(b, trigger);
        AnchorPosition::new(parts.popup.placement).with_target(parts.popup.anchor_target).attach(
            trigger,
            move |r| state.is_open(r),
            move |b| {
                let id = parts.id.as_deref();
                let list = picker_list(id, &label);
                let render = styled_options(id, collection, &parts.row_style, parts.render(collection));
                let list = match &parts.virtualized {
                    Some(options) => state.virtual_options(b, list, options.clone(), render),
                    None => state.options(list, render),
                };
                parts.panel(trigger_width).child(list)
            },
        )
    }
}

impl_styled!([K, T] Select<K, T>);

impl<K: Clone + Eq + Hash + Display + 'static, T: 'static> IntoView for Select<K, T> {
    fn into_view(self) -> View {
        match &self.parts.id {
            Some(id) => scope(format!("Select[{id}]"), move |b| self.build(b)),
            None => scoped(move |b| self.build(b)),
        }
    }

    fn with_component(mut self, component: Component) -> Self {
        self.root = self.root.configure(move |element| element.with_component(component));
        self
    }
}
