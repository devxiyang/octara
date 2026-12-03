//! A compact keyboard shortcut label.

use crate::theme::builder::{Root, impl_styled};
use octara::prelude::*;

/// A keycap or shortcut label.
#[must_use]
pub struct Kbd {
    root: Root,
    label: El,
}

/// Creates a label for a key or key combination.
pub fn kbd(label: impl IntoText) -> Kbd {
    Kbd { root: Root::default(), label: text(label) }
}

impl_styled!(Kbd);

impl Kbd {
    pub fn build(self, _: &mut BuildCx<'_>) -> El {
        self.element()
    }

    fn element(self) -> El {
        self.root.apply(
            self.label
                .role(Role::Code)
                .shrink_0()
                .px_1_5()
                .py_0()
                .rounded_sm()
                .border(1.0)
                .border_color(ColorToken::Border)
                .bg_surface()
                .text_xs()
                .text_muted()
                .tabular_nums(true)
                .select_none(),
        )
    }
}

impl IntoView for Kbd {
    fn into_view(self) -> View {
        self.element().into_view()
    }
}
