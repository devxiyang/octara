//! Editing and commit behavior for a numeric text field.

use crate::headless::{
    Control,
    core::numeric::{Range, consumed},
};
use octara::prelude::*;

/// Parses a complete finite draft while preserving incomplete text in the caller's editor.
pub fn parse_number(draft: &str) -> Option<f64> {
    draft.trim().parse::<f64>().ok().filter(|value| value.is_finite())
}

#[derive(Clone, Copy)]
pub struct NumberFieldState {
    draft: Binding<String>,
    range: Range,
}

impl NumberFieldState {
    pub fn new(build: &mut BuildCx<'_>, draft: impl Into<Control<String>>, range: Range) -> Self {
        Self { draft: draft.into().bind(build), range }
    }

    pub fn value(self, read: &mut ReadCx<'_>) -> Option<f64> {
        read.with(self.draft, |draft| parse_number(draft))
    }

    /// Commits a finite draft to the range and preserves an incomplete draft.
    pub fn commit(self, write: &mut WriteCx<'_>) {
        if let Some(value) = write.read(|read| self.value(read)) {
            self.set(write, value);
        }
    }

    fn set(self, write: &mut WriteCx<'_>, value: f64) {
        write.set(self.draft, self.range.normalize_text(value));
    }

    pub fn input(self, element: TextInput) -> TextInput {
        element
            .role(Role::SpinButton)
            .value(self.draft)
            .submit_on_enter()
            .numeric_range(bind(move |read| self.range.expose(self.value(read))))
            .invalid_when(move |read| self.value(read).is_none_or(|value| value < self.range.min || value > self.range.max))
            .behavior_first(|behavior| {
                behavior
                    .on_input(move |write, draft| write.set(self.draft, draft.into()))
                    .on_submit(move |write| self.commit(write))
                    .on(HandlerKind::Blur, move |write, _| self.commit(write))
                    .on_key(move |write, event| {
                        if !event.modifiers.is_empty() {
                            return false;
                        }
                        let step = match event.key {
                            Key::Up => 1,
                            Key::Down => -1,
                            _ => return false,
                        };
                        if let Some(value) = write.read(|read| self.value(read)) {
                            self.set(write, self.range.step_by(value, step));
                        }
                        true
                    })
                    .handle(HandlerKind::Accessibility, move |write, event| {
                        let HandlerEvent::Accessibility(action) = event else { return HandlerOutcome::default() };
                        let value = write.read(|read| self.value(read));
                        let Some(value) = self.range.request(value, action) else { return HandlerOutcome::default() };
                        if let Some(value) = value {
                            self.set(write, value);
                        }
                        consumed()
                    })
            })
    }
}
