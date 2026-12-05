//! Modal dialog parts with window-managed focus and dismissal.

use crate::headless::{
    core::control::Control,
    core::{
        id::Id,
        overlay::{DismissableLayer, FocusScope, close_scope},
    },
};
use octara::prelude::*;

/// Controls a portaled modal dialog or alert dialog.
#[derive(Clone, Copy)]
pub struct DialogState {
    open: Binding<bool>,
    id: Id,
    layer: DismissableLayer,
    role: SemanticRole,
}

impl DialogState {
    pub fn new(build: &mut BuildCx<'_>, open: impl Into<Control<bool>>) -> Self {
        Self::controlled(open.into().bind(build))
    }

    /// Uses an existing open binding without allocating any state in a build scope.
    pub fn controlled(open: Binding<bool>) -> Self {
        Self { open, id: Id::new(), layer: DismissableLayer::modal(), role: SemanticRole::Dialog }
    }

    pub fn focus_trap(mut self, features: FocusTrapFeatures) -> Self {
        self.layer = self.layer.focus_scope(FocusScope::new(features));
        self
    }

    pub fn dismiss_on_outside_press(mut self, dismiss: bool) -> Self {
        self.layer = self.layer.dismiss_on_outside_press(dismiss);
        self
    }

    pub fn alert(mut self) -> Self {
        self.role = SemanticRole::Dialog;
        self
    }

    pub fn is_open(self, read: &mut ReadCx<'_>) -> bool {
        read.get(self.open)
    }

    pub fn set_open(self, write: &mut WriteCx<'_>, open: bool) {
        write.set(self.open, open);
    }

    /// Attaches the dialog portal to any caller-owned element. Content may include a
    /// panel and a sibling backdrop. The portal honors exit motion on its descendants.
    pub fn root<C>(self, owner: El<C>, content: impl FnMut(&mut BuildCx<'_>) -> El + 'static) -> El<C> {
        self.portal_when(owner, move |read| self.is_open(read), content)
    }

    pub(crate) fn portal_when<C>(
        self,
        owner: El<C>,
        open: impl FnMut(&mut ReadCx<'_>) -> bool + 'static,
        content: impl FnMut(&mut BuildCx<'_>) -> El + 'static,
    ) -> El<C> {
        owner.portal_part(open, close_scope(move |write| self.set_open(write, false), content))
    }

    pub fn panel<C>(self, element: El<C>) -> El<C> {
        let panel = element.semantic_role(self.role).labelled_by(self.id.part("title")).described_by(self.id.part("description"));
        self.layer.bind(panel, move |write| self.set_open(write, false))
    }

    /// Marks a sibling of the panel as a decorative backdrop. The layer handles dismissal.
    pub fn backdrop<C>(self, element: El<C>) -> El<C> {
        element.decorative()
    }

    pub fn title<C>(self, element: El<C>) -> El<C> {
        element.id(self.id.part("title")).semantic_role(SemanticRole::Heading)
    }

    pub fn description<C>(self, element: El<C>) -> El<C> {
        element.id(self.id.part("description")).semantic_role(SemanticRole::Text)
    }
}
