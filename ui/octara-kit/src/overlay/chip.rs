//! A small label with an optional remove action.

use crate::{
    KitLocale,
    action::icon_button::{IconButton, icon_button},
    theme::builder::{Root, impl_styled},
};
use octara::prelude::*;
use std::sync::Arc;

type Remove = Box<dyn FnOnce(IconButton) -> IconButton>;

/// A compact attachment, filter, or tag.
#[must_use]
pub struct Chip {
    root: Root,
    label: El,
    label_style: StylePatch,
    remove_item: Option<String>,
    remove: Option<Remove>,
}

pub fn chip(label: impl IntoText) -> Chip {
    Chip { root: Root::default(), label: text(label), label_style: StylePatch::default(), remove_item: None, remove: None }
}

impl Chip {
    /// Adds a remove action with an accessible name derived from the given item name.
    pub fn remove_item(mut self, item: impl Into<String>) -> Self {
        self.remove_item = Some(item.into());
        self
    }

    /// Customizes the remove action, including its press handler.
    pub fn configure_remove(mut self, configure: impl FnOnce(IconButton) -> IconButton + 'static) -> Self {
        self.remove = Some(Box::new(configure));
        self
    }

    pub fn style_label(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.label_style = style(self.label_style);
        self
    }

    pub fn test_id(mut self, id: impl IntoProp<Arc<str>>) -> Self {
        let id = id.into_prop();
        self.root = self.root.configure(move |root| root.test_id(id));
        self
    }

    /// Resolves the chip to an element for APIs that accept an `El`.
    #[track_caller]
    pub fn build(self, build: &mut BuildCx<'_>) -> El {
        let mut chip = row()
            .items_center()
            .gap_1()
            .min_h(sp(6.0))
            .px(sp(2.0))
            .rounded_md()
            .border(1)
            .border_color(ColorToken::Border)
            .bg_surface()
            .text_xs()
            .text_color(ColorToken::Text)
            .child(self.label.min_w(0).text_overflow(TextOverflow::Ellipsis).style_patch(&self.label_style));
        if let Some(item) = self.remove_item {
            let label = KitLocale::get(build).remove_item.replace("{item}", &item);
            let remove = icon_button(octara_icons::X).label(label).size(sp(5.0));
            let remove = if let Some(configure) = self.remove { configure(remove) } else { remove };
            chip = chip.pr(sp(0.5)).child(remove);
        }
        self.root.apply(chip)
    }
}

impl_styled!(Chip);

impl IntoView for Chip {
    fn into_view(self) -> View {
        scoped(move |build| self.build(build))
    }
}
