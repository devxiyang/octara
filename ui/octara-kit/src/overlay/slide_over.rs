//! Themed bottom sheets and side drawers.

use crate::theme::builder::{Root, impl_styled};
use octara::prelude::*;
use octara_headless::overlay::slide_over::SlideOverState;
pub use octara_headless::{BottomSheetState, DrawerSide, DrawerState};

use super::dialog::{ModalParts, PanelLayout, modal_slots, portal_owner};

/// A bottom-edge modal with a swipe-to-dismiss handle.
pub struct Sheet {
    root: Root,
    state: BottomSheetState,
    height: Length,
    parts: ModalParts,
}

pub fn sheet(state: BottomSheetState) -> Sheet {
    Sheet { root: Root::default(), state, height: Length::Auto, parts: ModalParts::new("sheet", "Sheet") }
}

impl_styled!(Sheet);

impl Sheet {
    modal_slots!();

    pub fn height(mut self, height: impl Into<Length>) -> Self {
        self.height = height.into();
        self
    }

    pub fn dismiss_on_outside_press(mut self, enabled: bool) -> Self {
        self.state = self.state.dismiss_on_outside_press(enabled);
        self
    }

    pub fn build(self) -> El {
        slide_over(self.root, self.state, self.parts, PanelLayout::Bottom(self.height))
    }
}

impl IntoView for Sheet {
    fn into_view(self) -> View {
        self.build().into_view()
    }
}

/// An edge-attached modal with a swipe-to-dismiss header.
pub struct Drawer {
    root: Root,
    state: DrawerState,
    width: Length,
    parts: ModalParts,
}

pub fn drawer(state: DrawerState) -> Drawer {
    Drawer { root: Root::default(), state, width: ContainerWidthToken::Xs.into(), parts: ModalParts::new("drawer", "Drawer") }
}

impl_styled!(Drawer);

impl Drawer {
    modal_slots!();

    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    pub fn dismiss_on_outside_press(mut self, enabled: bool) -> Self {
        self.state = self.state.dismiss_on_outside_press(enabled);
        self
    }

    pub fn build(self) -> El {
        slide_over(self.root, self.state, self.parts, PanelLayout::Side(self.state.side(), self.width))
    }
}

impl IntoView for Drawer {
    fn into_view(self) -> View {
        self.build().into_view()
    }
}

fn slide_over<Edge: Copy + 'static>(mut root: Root, state: SlideOverState<Edge>, mut parts: ModalParts, layout: PanelLayout) -> El {
    parts.apply_root(&mut root);
    state.root(root.apply(portal_owner()), move |build| {
        parts.render(build, state.dialog(), layout, |header| state.drag_handle(header), |panel| state.panel(panel))
    })
}
