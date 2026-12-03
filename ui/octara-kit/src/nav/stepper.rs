//! A compact sequence of completed, current, and upcoming steps.

use crate::{
    KitLocale,
    theme::builder::{Root, impl_styled},
};
use octara::prelude::*;
use std::{cmp::Ordering, sync::Arc};

/// A read-only list marking the current step and completed steps.
#[must_use]
pub struct Stepper<S> {
    root: Root,
    current: S,
    steps: Vec<El>,
    item_style: StylePatch,
    marker_style: StylePatch,
    label_style: StylePatch,
}

/// Builds a stepper with a zero-based current step. A value beyond the last step marks all steps complete.
pub fn stepper<S: Readable<usize>>(current: S) -> Stepper<S> {
    Stepper {
        root: Root::default(),
        current,
        steps: Vec::new(),
        item_style: StylePatch::default(),
        marker_style: StylePatch::default(),
        label_style: StylePatch::default(),
    }
}

impl<S> Stepper<S> {
    /// Appends a step in sequence order.
    pub fn step(mut self, label: impl IntoText) -> Self {
        self.steps.push(text(label));
        self
    }

    pub fn style_step(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.item_style = style(self.item_style);
        self
    }

    pub fn style_marker(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.marker_style = style(self.marker_style);
        self
    }

    pub fn style_label(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.label_style = style(self.label_style);
        self
    }

    pub fn label(mut self, label: impl IntoProp<Arc<str>>) -> Self {
        let label = label.into_prop();
        self.root = self.root.label(label);
        self
    }

    pub fn test_id(mut self, id: impl IntoProp<Arc<str>>) -> Self {
        let id = id.into_prop();
        self.root = self.root.test_id(id);
        self
    }
}

impl_styled!([S] Stepper<S>);

impl<S: Readable<usize>> IntoView for Stepper<S> {
    fn into_view(self) -> View {
        scoped(move |build| {
            let locale = KitLocale::get(build);
            let Self { root, current, steps, item_style, marker_style, label_style } = self;
            let nodes = steps.into_iter().enumerate().map(|(index, label)| {
                let phase = move |read: &mut ReadCx<'_>| read.get(current).cmp(&index);
                let marker = el()
                    .size(sp(6.0))
                    .shrink(0.0)
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border(1)
                    .border_color(ColorToken::Border)
                    .bg_surface()
                    .text_xs()
                    .text_muted()
                    .text_weight(600)
                    .tabular_nums(true)
                    .style_with(move |read, style| match phase(read) {
                        Ordering::Equal => style.bg_accent().border_color(ColorToken::Accent).text_color(ColorToken::AccentText),
                        Ordering::Greater => {
                            style.bg(ColorToken::AccentSubtle).border_color(ColorToken::AccentBorder).text_color(ColorToken::Accent)
                        }
                        Ordering::Less => style,
                    })
                    .style_patch(&marker_style)
                    .a11y_hidden()
                    .child(show(move |read| phase(read).is_gt(), |_| icon(octara_icons::CHECK.into()).size(sp(3.0))))
                    .child(text((index + 1).to_string()).visible_when(bind(move |read| !phase(read).is_gt())));
                let label = label.min_w(0).text_sm().style_patch(&label_style);
                row()
                    .role(Role::ListItem)
                    .description(bind(move |read| match phase(read) {
                        Ordering::Less => locale.upcoming_step,
                        Ordering::Equal => locale.current_step,
                        Ordering::Greater => locale.completed_step,
                    }))
                    .items_center()
                    .gap_2()
                    .style_patch(&item_style)
                    .child(marker)
                    .child(label)
            });
            root.apply(row().role(Role::List).flex_wrap().items_center().gap_3().children(nodes))
        })
    }
}
