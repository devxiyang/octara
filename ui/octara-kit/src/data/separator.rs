//! Themed separator rules.

use crate::theme::builder::{Root, impl_styled};
use octara::prelude::*;

/// A visual rule with separator semantics.
#[must_use]
pub struct Separator {
    root: Root,
    vertical: bool,
}

/// Creates a horizontal rule.
pub fn separator() -> Separator {
    Separator { root: Root::default(), vertical: false }
}

impl_styled!(Separator);

impl Separator {
    pub fn test_id(mut self, value: impl IntoProp<std::sync::Arc<str>>) -> Self {
        let value = value.into_prop();
        self.root = self.root.configure(move |element| element.test_id(value));
        self
    }

    /// Uses a vertical rule that stretches to the parent height.
    pub fn vertical(mut self) -> Self {
        self.vertical = true;
        self
    }

    pub fn build(self, _: &mut BuildCx<'_>) -> El {
        self.element()
    }

    fn element(self) -> El {
        let line = el().role(Role::Separator).shrink_0().bg(ColorToken::Border);
        let line = if self.vertical {
            line.w(1.0).h_full().orientation(Orientation::Vertical)
        } else {
            line.w_full().h(1.0).orientation(Orientation::Horizontal)
        };
        self.root.apply(line)
    }
}

impl IntoView for Separator {
    fn into_view(self) -> View {
        self.element().into_view()
    }
}
