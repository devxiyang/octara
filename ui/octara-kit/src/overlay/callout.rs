//! Inline announcements with semantic iconography.

use super::badge::tone_color;
use crate::{
    Tone,
    theme::builder::{Root, impl_styled},
};
use octara::prelude::*;
use octara_icons as icons;

/// An inline status or alert with optional supporting text and actions.
#[must_use]
pub struct Callout {
    root: Root,
    message: El,
    detail: Option<El>,
    actions: Vec<View>,
    tone: Tone,
    icon_style: StylePatch,
    body_style: StylePatch,
    action_style: StylePatch,
}

pub fn callout(message: impl IntoText) -> Callout {
    Callout {
        root: Root::default(),
        message: text(message),
        detail: None,
        actions: Vec::new(),
        tone: Tone::default(),
        icon_style: StylePatch::default(),
        body_style: StylePatch::default(),
        action_style: StylePatch::default(),
    }
}

impl Callout {
    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    pub fn detail(mut self, detail: impl IntoText) -> Self {
        self.detail = Some(text(detail));
        self
    }

    pub fn action(mut self, action: impl IntoView) -> Self {
        self.actions.push(action.into_view());
        self
    }

    pub fn style_icon(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.icon_style = style(self.icon_style);
        self
    }

    pub fn style_body(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.body_style = style(self.body_style);
        self
    }

    pub fn style_actions(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.action_style = style(self.action_style);
        self
    }

    pub fn test_id(mut self, id: impl IntoProp<std::sync::Arc<str>>) -> Self {
        let id = id.into_prop();
        self.root = self.root.configure(move |root| root.test_id(id));
        self
    }
}

impl_styled!(Callout);

impl IntoView for Callout {
    fn into_view(self) -> View {
        let (mark, role) = match self.tone {
            Tone::Neutral | Tone::Accent => (icons::INFO, Role::Status),
            Tone::Success => (icons::CHECK_CIRCLE, Role::Status),
            Tone::Warning => (icons::WARNING, Role::Alert),
            Tone::Danger => (icons::WARNING_CIRCLE, Role::Alert),
        };
        let color = tone_color(self.tone);
        let mut body = col()
            .grow(1.0)
            .basis(0.0)
            .min_w(0)
            .gap_1()
            .style_patch(&self.body_style)
            .child(self.message.text_sm().text_weight(500).text_color(ColorToken::Text))
            .children(self.detail.map(|detail| detail.text_sm().text_muted()));
        if !self.actions.is_empty() {
            body = body.child(row().gap_2().flex_wrap().style_patch(&self.action_style).children(self.actions));
        }
        self.root
            .apply(
                row()
                    .role(role)
                    .live(Live::Polite)
                    .align(AlignItems::Start)
                    .gap_3()
                    .p_3()
                    .rounded_lg()
                    .border(1)
                    .border_color(color.alpha(0.25))
                    .bg(color.alpha(0.10))
                    .child(icon(mark.into()).text_color(color).mt(sp(0.5)).shrink(0.0).a11y_hidden().style_patch(&self.icon_style))
                    .child(body),
            )
            .into_view()
    }
}
