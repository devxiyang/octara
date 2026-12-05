//! Checkbox behavior with a scope-owned or external value.

#[cfg(all(test, not(target_arch = "wasm32")))]
use crate::headless::core::control::Control;
use octara::prelude::*;

/// The representation of a checkbox's binding.
pub trait CheckValue: Copy + 'static {
    fn checked(self) -> Checked;
    fn toggle(self) -> Self;
}

impl CheckValue for bool {
    fn checked(self) -> Checked {
        self.into()
    }

    fn toggle(self) -> Self {
        !self
    }
}

impl CheckValue for Checked {
    fn checked(self) -> Checked {
        self
    }

    fn toggle(self) -> Self {
        match self {
            Checked::Checked => Checked::Unchecked,
            Checked::Unchecked | Checked::Mixed => Checked::Checked,
        }
    }
}

/// The value shared by a checkbox's parts.
#[derive(Clone, Copy)]
pub struct CheckboxState<T: CheckValue = bool> {
    value: Binding<T>,
}

impl<T: CheckValue> CheckboxState<T> {
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub fn new(build: &mut BuildCx<'_>, value: impl Into<Control<T>>) -> Self {
        Self::controlled(value.into().bind(build))
    }

    /// Uses an existing binding directly.
    pub fn controlled(value: Binding<T>) -> Self {
        Self { value }
    }

    pub fn checkbox<C>(self, element: El<C>) -> El<C> {
        checkable(element.checkbox_style(), self.value, SemanticRole::Toggle)
    }
}

pub(crate) fn checkable<C, T: CheckValue>(element: El<C>, value: Binding<T>, role: SemanticRole) -> El<C> {
    crate::headless::action::interactive::data_interactive(element)
        .semantic_role(role)
        .focusable()
        .checked(move |read: &mut ReadCx<'_>| read.get(value).checked())
        .behavior_first(|behavior| {
            behavior.on_toggle(move |write| {
                let next = write.get(value).toggle();
                write.set(value, next);
            })
        })
}
