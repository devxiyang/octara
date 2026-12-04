//! Modal sheets attached to the bottom, leading, or trailing window edge.

pub use crate::headless::{overlay::sheet::SheetEdge, overlay::sheet::SheetState};
use crate::theme::builder::{Root, impl_styled};
use octara::prelude::*;

use super::dialog::{ModalParts, PanelLayout, modal_slots, portal_owner};

/// An edge-attached modal with swipe-to-dismiss behavior.
pub struct Sheet {
    root: Root,
    state: SheetState,
    extent: Length,
    parts: ModalParts,
}

pub fn sheet(state: SheetState) -> Sheet {
    let extent = match state.edge() {
        SheetEdge::Bottom => Length::Auto,
        SheetEdge::Leading | SheetEdge::Trailing => 320.into(),
    };
    Sheet { root: Root::default(), state, extent, parts: ModalParts::new("sheet", "Sheet") }
}

impl_styled!(Sheet);

impl Sheet {
    modal_slots!();

    /// Sets the sheet's size along its direction of travel.
    pub fn extent(mut self, extent: impl Into<Length>) -> Self {
        self.extent = extent.into();
        self
    }

    pub fn dismiss_on_outside_press(mut self, enabled: bool) -> Self {
        self.state = self.state.dismiss_on_outside_press(enabled);
        self
    }

    pub fn build(self) -> El {
        let Self { mut root, state, extent, mut parts } = self;
        let layout = match state.edge() {
            SheetEdge::Bottom => PanelLayout::Bottom(extent),
            edge => PanelLayout::Side(edge, extent),
        };
        parts.apply_root(&mut root);
        state.root(root.apply(portal_owner()), move |build| {
            parts.render(build, state.dialog(), layout, |header| state.drag_handle(header), |panel| state.panel(panel))
        })
    }
}

impl IntoView for Sheet {
    fn into_view(self) -> View {
        self.build().into_view()
    }
}
