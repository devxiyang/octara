//! Themed tooltip triggers for the shared window tooltip layer.

use crate::theme::builder::{Root, impl_styled};
use octara::prelude::*;
use std::sync::Arc;

/// A trigger with a tooltip and optional zero-delay group navigation.
pub struct Tooltip {
    root: Root,
    trigger: El,
    text: Prop<Arc<str>>,
    group: Option<&'static str>,
}

pub fn tooltip(text: impl IntoProp<Arc<str>>) -> Tooltip {
    Tooltip { root: Root::default(), trigger: hstack(), text: text.into_prop(), group: Some("kit-tooltip") }
}

impl Tooltip {
    pub fn trigger(mut self, trigger: El) -> Self {
        self.trigger = trigger;
        self
    }

    /// Moving between visible tips in this group retains and retargets the shared surface.
    pub fn group(mut self, group: &'static str) -> Self {
        self.group = Some(group);
        self
    }

    pub fn build(self) -> El {
        let trigger = self.trigger.tooltip(self.text);
        self.root.apply(match self.group {
            Some(group) => trigger.group(group),
            None => trigger,
        })
    }
}

impl_styled!(Tooltip);

impl IntoView for Tooltip {
    fn into_view(self) -> View {
        self.build().into_view()
    }
}
