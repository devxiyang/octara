//! A decorative loading placeholder.

use crate::theme::builder::{Root, impl_styled};
use octara::prelude::*;

/// A placeholder whose dimensions can be styled to match the content it will replace.
#[must_use]
pub struct Skeleton {
    root: Root,
}

pub fn skeleton() -> Skeleton {
    Skeleton { root: Root::default() }
}

impl Skeleton {
    pub fn test_id(mut self, id: impl IntoProp<std::sync::Arc<str>>) -> Self {
        let id = id.into_prop();
        self.root = self.root.configure(move |root| root.test_id(id));
        self
    }
}

impl_styled!(Skeleton);

impl IntoView for Skeleton {
    fn into_view(self) -> View {
        self.root.apply(el().w_full().h(sp(4.0)).rounded_sm().bg_surface_hover().a11y_hidden()).into_view()
    }
}
