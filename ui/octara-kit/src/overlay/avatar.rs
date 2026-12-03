//! A circular profile image with an initials fallback.

use crate::theme::builder::{Root, impl_styled};
use octara::prelude::*;

/// A profile image or a fallback using the person's initials.
#[must_use]
pub struct Avatar {
    root: Root,
    name: String,
    picture: Option<Image>,
    visual_style: StylePatch,
}

pub fn avatar(name: impl Into<String>) -> Avatar {
    Avatar { root: Root::default(), name: name.into(), picture: None, visual_style: StylePatch::default() }
}

impl Avatar {
    pub fn picture(mut self, picture: &Image) -> Self {
        self.picture = Some(picture.clone());
        self
    }

    pub fn style_visual(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.visual_style = style(self.visual_style);
        self
    }

    pub fn test_id(mut self, id: impl IntoProp<std::sync::Arc<str>>) -> Self {
        let id = id.into_prop();
        self.root = self.root.configure(move |root| root.test_id(id));
        self
    }
}

impl_styled!(Avatar);

impl IntoView for Avatar {
    fn into_view(self) -> View {
        let visual = self
            .picture
            .as_ref()
            .map_or_else(|| initials(&self.name), |picture| image(picture).size(rel(1.0)).object_fit(ObjectFit::Cover));
        self.root
            .apply(
                el().role(Role::Image)
                    .label(self.name)
                    .size(sp(8.0))
                    .shrink(0.0)
                    .overflow_x(Overflow::Hidden)
                    .overflow_y(Overflow::Hidden)
                    .rounded_full()
                    .bg_surface_pressed()
                    .text_color(ColorToken::Text)
                    .items_center()
                    .justify_center()
                    .child(visual.a11y_hidden().style_patch(&self.visual_style)),
            )
            .into_view()
    }
}

fn initials(name: &str) -> El {
    let mut words = name.split_whitespace();
    let Some(first) = words.next().and_then(|word| word.chars().next()) else {
        return icon(octara_icons::USER.into()).size(sp(4.0));
    };
    let last = words.next_back().and_then(|word| word.chars().next());
    let initials: String = std::iter::once(first).chain(last).flat_map(char::to_uppercase).collect();
    text(initials).text_xs().text_weight(600)
}
