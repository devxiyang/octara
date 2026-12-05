//! Numeric progress semantics for the caller’s presentation.

use octara::prelude::*;

#[derive(Clone, Copy)]
pub struct ProgressState<S> {
    value: S,
    max: f64,
}

impl<S: Readable<Option<f64>>> ProgressState<S> {
    pub fn new(value: S, max: f64) -> Self {
        assert!(max.is_finite() && max > 0.0, "progress requires a positive finite maximum");
        Self { value, max }
    }

    pub fn value(self, read: &mut ReadCx<'_>) -> Option<f64> {
        read.get(self.value).filter(|value| value.is_finite()).map(|value| value.clamp(0.0, self.max))
    }

    pub fn progress<C>(self, element: El<C>) -> El<C> {
        element.semantic_role(SemanticRole::Progress).numeric_range(bind(move |read| NumericRange {
            value: self.value(read),
            min: 0.0,
            max: self.max,
            step: None,
        }))
    }
}
