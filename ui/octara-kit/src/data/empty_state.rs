//! A placeholder for empty collections or first-use screens.

use crate::theme::builder::{Root, impl_styled};
use octara::prelude::*;

/// A message with optional supporting copy, icon, and actions.
#[must_use]
pub struct EmptyState {
    root: Root,
    title: El,
    description: Option<El>,
    icon: Option<View>,
    actions: Option<View>,
    icon_style: StylePatch,
    title_style: StylePatch,
    description_style: StylePatch,
    actions_style: StylePatch,
}

/// Creates an empty-state message.
pub fn empty_state(title: impl IntoText) -> EmptyState {
    EmptyState {
        root: Root::default(),
        title: text(title),
        description: None,
        icon: None,
        actions: None,
        icon_style: StylePatch::default(),
        title_style: StylePatch::default(),
        description_style: StylePatch::default(),
        actions_style: StylePatch::default(),
    }
}

impl_styled!(EmptyState);

impl EmptyState {
    pub fn description(mut self, description: impl IntoText) -> Self {
        self.description = Some(text(description));
        self
    }

    pub fn icon(mut self, icon: impl IntoView) -> Self {
        self.icon = Some(icon.into_view());
        self
    }

    pub fn actions(mut self, actions: impl IntoView) -> Self {
        self.actions = Some(actions.into_view());
        self
    }

    pub fn style_icon(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.icon_style = style(self.icon_style);
        self
    }

    pub fn style_title(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.title_style = style(self.title_style);
        self
    }

    pub fn style_description(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.description_style = style(self.description_style);
        self
    }

    pub fn style_actions(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.actions_style = style(self.actions_style);
        self
    }

    pub fn configure(mut self, configure: impl FnOnce(El) -> El + 'static) -> Self {
        self.root = self.root.configure(configure);
        self
    }

    pub fn build(self, _: &mut BuildCx<'_>) -> El {
        self.element()
    }

    fn element(self) -> El {
        let mut empty = col().role(Role::Group).align(AlignItems::Center).justify(JustifyContent::Center).gap_2().p_4().min_w_0();
        if let Some(icon) = self.icon {
            empty = empty.child(el().text_muted().a11y_hidden().style_patch(&self.icon_style).child(icon));
        }
        empty =
            empty
                .child(
                    self.title
                        .role(Role::Heading)
                        .level(3)
                        .text_base()
                        .text_weight(600)
                        .text_align(TextAlign::Center)
                        .style_patch(&self.title_style),
                )
                .child(self.description.map(|description| {
                    description.text_sm().text_muted().text_align(TextAlign::Center).style_patch(&self.description_style)
                }));
        if let Some(actions) = self.actions {
            empty = empty.child(
                row()
                    .align(AlignItems::Center)
                    .justify(JustifyContent::Center)
                    .flex_wrap()
                    .gap_2()
                    .style_patch(&self.actions_style)
                    .child(actions),
            );
        }
        self.root.apply(empty)
    }
}

impl IntoView for EmptyState {
    fn into_view(self) -> View {
        self.element().into_view()
    }
}
