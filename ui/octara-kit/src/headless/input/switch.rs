//! Boolean switch behavior.

use super::checkbox::checkable;
#[cfg(all(test, not(target_arch = "wasm32")))]
use crate::headless::core::control::Control;
use octara::prelude::*;

#[derive(Clone, Copy)]
pub struct SwitchState {
    value: Binding<bool>,
}

impl SwitchState {
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub fn new(build: &mut BuildCx<'_>, value: impl Into<Control<bool>>) -> Self {
        Self::controlled(value.into().bind(build))
    }

    /// Uses an existing binding directly.
    pub fn controlled(value: Binding<bool>) -> Self {
        Self { value }
    }

    pub fn switch<C>(self, element: El<C>) -> El<C> {
        checkable(element.switch_style(), self.value, SemanticRole::Toggle)
    }
}
