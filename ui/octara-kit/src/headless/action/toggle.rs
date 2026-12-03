//! Toggle buttons with a scope-owned or external pressed value.

use crate::headless::{Control, input::checkbox::checkable};
use octara::prelude::*;

#[derive(Clone, Copy)]
pub struct ToggleState {
    pressed: Binding<bool>,
}

impl ToggleState {
    pub fn new(build: &mut BuildCx<'_>, pressed: impl Into<Control<bool>>) -> Self {
        Self::controlled(pressed.into().bind(build))
    }

    /// Uses an existing binding directly.
    pub fn controlled(pressed: Binding<bool>) -> Self {
        Self { pressed }
    }

    pub fn pressed(self) -> Binding<bool> {
        self.pressed
    }

    pub fn button<C>(self, element: El<C>) -> El<C> {
        checkable(element, self.pressed, Role::Button)
    }
}
