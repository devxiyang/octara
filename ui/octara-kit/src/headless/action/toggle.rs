//! Toggle buttons with a scope-owned or external pressed value.

#[cfg(all(test, not(target_arch = "wasm32")))]
use crate::headless::core::control::Control;
use crate::headless::input::checkbox::checkable;
use octara::prelude::*;

#[derive(Clone, Copy)]
pub struct ToggleState {
    pressed: Binding<bool>,
}

impl ToggleState {
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub fn new(build: &mut BuildCx<'_>, pressed: impl Into<Control<bool>>) -> Self {
        Self::controlled(pressed.into().bind(build))
    }

    /// Uses an existing binding directly.
    pub fn controlled(pressed: Binding<bool>) -> Self {
        Self { pressed }
    }

    pub fn button<C>(self, element: El<C>) -> El<C> {
        checkable(element, self.pressed, SemanticRole::Button)
    }
}
