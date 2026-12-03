//! A themed surface with concentric corners and named content slots.

use crate::theme::{
    builder::{Root, impl_styled},
    parts::{concentric, elevated_surface},
};
use octara::prelude::*;

use super::reveal_actions;

const CARD_GROUP: &str = "kit-card";

/// An elevated surface for related content and actions.
#[must_use]
pub struct Card {
    root: Root,
    header: Option<View>,
    body: Vec<View>,
    footer: Option<View>,
    actions: Option<View>,
    radius: RadiusToken,
    inset: f32,
    header_style: StylePatch,
    body_style: StylePatch,
    footer_style: StylePatch,
    actions_style: StylePatch,
}

/// Creates a card and passes its remaining corner radius to nested controls.
pub fn card() -> Card {
    Card {
        root: Root::default(),
        header: None,
        body: Vec::new(),
        footer: None,
        actions: None,
        radius: RadiusToken::Xl2,
        inset: 3.0,
        header_style: StylePatch::default(),
        body_style: StylePatch::default(),
        footer_style: StylePatch::default(),
        actions_style: StylePatch::default(),
    }
}

impl_styled!(Card);

impl Card {
    pub fn header(mut self, content: impl IntoView) -> Self {
        self.header = Some(content.into_view());
        self
    }

    pub fn body(mut self, content: impl IntoView) -> Self {
        self.body.clear();
        self.child(content)
    }

    pub fn child(mut self, content: impl IntoView) -> Self {
        self.body.push(content.into_view());
        self
    }

    pub fn footer(mut self, content: impl IntoView) -> Self {
        self.footer = Some(content.into_view());
        self
    }

    /// Adds secondary header actions that reveal on hover, keyboard focus, or touch.
    pub fn actions(mut self, content: impl IntoView) -> Self {
        self.actions = Some(content.into_view());
        self
    }

    /// Sets the theme spacing steps used for padding and descendant corner radii.
    pub fn inset(mut self, spacing_steps: f32) -> Self {
        self.inset = spacing_steps;
        self
    }

    /// Sets the outer corner token used to calculate descendant corner radii.
    pub fn corner_radius(mut self, radius: RadiusToken) -> Self {
        self.radius = radius;
        self
    }

    pub fn style_header(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.header_style = style(self.header_style);
        self
    }

    pub fn style_body(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.body_style = style(self.body_style);
        self
    }

    pub fn style_footer(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.footer_style = style(self.footer_style);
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
        let mut card = concentric(elevated_surface(col().gap_3()), self.radius, self.inset);
        if self.actions.is_some() {
            card = card.group(CARD_GROUP).track_interaction();
        }
        if self.header.is_some() || self.actions.is_some() {
            let mut header =
                row().align(AlignItems::Center).gap_2().style_patch(&self.header_style).child(col().grow(1.0).min_w_0().child(self.header));
            if let Some(actions) = self.actions {
                header = header.child(reveal_actions(CARD_GROUP, actions).style_patch(&self.actions_style));
            }
            card = card.child(header);
        }
        if !self.body.is_empty() {
            card = card.child(col().min_w_0().gap_2().style_patch(&self.body_style).children(self.body));
        }
        if let Some(footer) = self.footer {
            card = card.child(col().min_w_0().style_patch(&self.footer_style).child(footer));
        }
        self.root.apply(card)
    }
}

impl IntoView for Card {
    fn into_view(self) -> View {
        self.element().into_view()
    }
}
