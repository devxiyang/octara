//! Navigation through a bounded set of pages.

use crate::{
    KitLocale,
    action::button::{ButtonVariant, Size},
    theme::{
        builder::{Root, impl_styled},
        parts::button_part,
    },
};
use octara::prelude::*;
use octara_icons as icons;
use std::sync::Arc;

/// Previous and next controls with a live page count.
#[must_use]
pub struct Pagination {
    root: Root,
    page: Binding<usize>,
    total: usize,
    arrow_style: StylePatch,
    counter_style: StylePatch,
}

/// Builds a paginator using one-based page numbers.
pub fn pagination(page: Binding<usize>) -> Pagination {
    Pagination { root: Root::default(), page, total: 1, arrow_style: StylePatch::default(), counter_style: StylePatch::default() }
}

impl Pagination {
    /// Sets the total number of pages. An empty result set has zero pages.
    pub fn total_pages(mut self, total: usize) -> Self {
        self.total = total;
        self
    }

    pub fn style_arrows(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.arrow_style = style(self.arrow_style);
        self
    }

    pub fn style_counter(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.counter_style = style(self.counter_style);
        self
    }

    pub fn label(mut self, label: impl IntoProp<Arc<str>>) -> Self {
        let label = label.into_prop();
        self.root = self.root.configure(move |root| root.label(label));
        self
    }

    pub fn test_id(mut self, id: impl IntoProp<Arc<str>>) -> Self {
        let id = id.into_prop();
        self.root = self.root.configure(move |root| root.test_id(id));
        self
    }
}

impl_styled!(Pagination);

impl IntoView for Pagination {
    fn into_view(self) -> View {
        scoped(move |build| {
            let Self { root, page, total, arrow_style, counter_style } = self;
            let locale = KitLocale::get(build);
            let current = move |read: &mut ReadCx<'_>| read.get(page).max(1).min(total);
            let previous = button_part(el().child(icon(icons::CARET_LEFT.into()).a11y_hidden()), Size::Sm, ButtonVariant::Ghost)
                .label(locale.previous_page)
                .disabled(bind(move |read| current(read) <= 1))
                .on_press(move |write| {
                    let page_number = write.read(current);
                    if page_number > 1 {
                        write.set(page, page_number - 1);
                    }
                })
                .style_patch(&arrow_style);
            let next = button_part(el().child(icon(icons::CARET_RIGHT.into()).a11y_hidden()), Size::Sm, ButtonVariant::Ghost)
                .label(locale.next_page)
                .disabled(bind(move |read| current(read) >= total))
                .on_press(move |write| {
                    let page_number = write.read(current);
                    if page_number < total {
                        write.set(page, page_number + 1);
                    }
                })
                .style_patch(&arrow_style);
            let counter =
                text(bind(move |read| locale.page_of.replace("{page}", &current(read).to_string()).replace("{total}", &total.to_string())))
                    .role(Role::Status)
                    .live(Live::Polite)
                    .text_sm()
                    .text_muted()
                    .tabular_nums(true)
                    .style_patch(&counter_style);
            root.apply(
                row().role(Role::Navigation).label(locale.pagination).items_center().gap_2().child(previous).child(counter).child(next),
            )
        })
    }
}
