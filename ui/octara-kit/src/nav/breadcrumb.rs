//! Breadcrumbs with decorative separators.

use crate::{
    KitLocale,
    theme::builder::{Root, impl_styled},
};
use octara::prelude::*;

/// A navigation landmark containing caller-authored links and actions.
#[must_use]
pub struct Breadcrumb {
    root: Root,
    crumbs: Vec<View>,
    separator_style: StylePatch,
}

pub fn breadcrumb(crumbs: impl IntoIterator<Item = impl IntoView>) -> Breadcrumb {
    Breadcrumb {
        root: Root::default(),
        crumbs: crumbs.into_iter().map(IntoView::into_view).collect(),
        separator_style: StylePatch::default(),
    }
}

impl Breadcrumb {
    pub fn style_separator(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.separator_style = style(self.separator_style);
        self
    }

    pub fn label(mut self, label: impl IntoProp<std::sync::Arc<str>>) -> Self {
        let label = label.into_prop();
        self.root = self.root.configure(move |root| root.label(label));
        self
    }

    pub fn test_id(mut self, id: impl IntoProp<std::sync::Arc<str>>) -> Self {
        let id = id.into_prop();
        self.root = self.root.configure(move |root| root.test_id(id));
        self
    }
}

impl_styled!(Breadcrumb);

impl IntoView for Breadcrumb {
    fn into_view(self) -> View {
        scoped(move |build| {
            let mut navigation = row().role(Role::Navigation).label(KitLocale::get(build).breadcrumb).gap_1().items_center().flex_wrap();
            for (index, crumb) in self.crumbs.into_iter().enumerate() {
                if index > 0 {
                    navigation = navigation.child(
                        icon(octara_icons::CARET_RIGHT.into())
                            .size(sp(3.0))
                            .text_muted()
                            .a11y_hidden()
                            .style_patch(&self.separator_style),
                    );
                }
                navigation = navigation.child(crumb);
            }
            self.root.apply(navigation)
        })
    }
}
