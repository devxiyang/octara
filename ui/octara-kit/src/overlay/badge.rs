//! A compact, noninteractive status label.

use crate::{
    Tone,
    theme::builder::{Root, impl_styled},
};
use octara::prelude::*;

/// A status label with a semantic tone.
#[must_use]
pub struct Badge {
    root: Root,
    label: El,
    tone: Tone,
}

pub fn badge(label: impl IntoText) -> Badge {
    Badge { root: Root::default(), label: text(label), tone: Tone::default() }
}

impl Badge {
    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    pub fn test_id(mut self, id: impl IntoProp<std::sync::Arc<str>>) -> Self {
        let id = id.into_prop();
        self.root = self.root.configure(move |root| root.test_id(id));
        self
    }
}

impl_styled!(Badge);

impl IntoView for Badge {
    fn into_view(self) -> View {
        let color = tone_color(self.tone);
        self.root
            .apply(
                self.label
                    .px(sp(2.0))
                    .py(sp(0.5))
                    .items_center()
                    .justify_center()
                    .text_align(TextAlign::Center)
                    .rounded_full()
                    .border(1)
                    .border_color(color.alpha(0.25))
                    .bg(color.alpha(0.10))
                    .text_xs()
                    .text_weight(600)
                    .text_color(color),
            )
            .into_view()
    }
}

pub(super) fn tone_color(tone: Tone) -> ColorToken {
    match tone {
        Tone::Neutral => ColorToken::TextMuted,
        Tone::Accent => ColorToken::Accent,
        Tone::Success => ColorToken::Success,
        Tone::Warning => ColorToken::Warning,
        Tone::Danger => ColorToken::Danger,
    }
}
