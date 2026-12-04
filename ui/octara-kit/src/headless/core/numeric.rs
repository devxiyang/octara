//! Bounds, snapping, and accessibility values shared by numeric inputs.

use octara::prelude::{A11yAction, HandlerOutcome, NumericRange};

/// Finite bounds and a positive increment for an editable numeric control.
#[derive(Clone, Copy, Debug)]
pub struct Range {
    pub(crate) min: f64,
    pub(crate) max: f64,
    step: f64,
    decimals: usize,
}

impl Range {
    pub fn new(min: f64, max: f64, step: f64) -> Self {
        assert!(min.is_finite() && max.is_finite() && min < max && (max - min).is_finite(), "range requires finite bounds");
        assert!(step.is_finite() && step > 0.0 && ((max - min) / step).is_finite(), "range requires a positive finite step");
        let decimals = [min, max, step].map(decimal_places).into_iter().max().unwrap_or(0);
        Self { min, max, step, decimals }
    }

    pub fn normalize(self, value: f64) -> f64 {
        let value = if value.is_nan() { self.min } else { value.clamp(self.min, self.max) };
        if value == self.min || value == self.max {
            return value;
        }
        let value = ((value - self.min) / self.step).round().mul_add(self.step, self.min).clamp(self.min, self.max);
        self.decimalize(value)
    }

    /// Formats a clamped and snapped value for a number field.
    pub fn normalize_text(self, value: f64) -> String {
        let normalized = self.normalize(value);
        if normalized == 0.0 { "0".into() } else { normalized.to_string() }
    }

    fn decimalize(self, value: f64) -> f64 {
        let digits = self.decimals;
        format!("{value:.digits$}").parse().expect("formatted finite number")
    }

    pub(crate) fn step_by(self, value: f64, steps: i32) -> f64 {
        let value = self.normalize(value);
        let ratio = (value - self.min) / self.step;
        let nearest = ratio.round();
        // A maximum that is between two steps is itself the final step.
        let index =
            if value == self.max && self.decimalize(nearest.mul_add(self.step, self.min)) != self.max { ratio.ceil() } else { nearest };
        self.normalize((index + f64::from(steps)).mul_add(self.step, self.min))
    }

    pub(crate) fn expose(self, value: Option<f64>) -> NumericRange {
        NumericRange { value, min: self.min, max: self.max, step: Some(self.step) }
    }

    pub(crate) fn request(self, current: Option<f64>, action: &A11yAction) -> Option<Option<f64>> {
        Some(match action {
            A11yAction::SetNumericValue(value) if value.is_finite() => Some(*value),
            A11yAction::Increment => current.map(|value| self.step_by(value, 1)),
            A11yAction::Decrement => current.map(|value| self.step_by(value, -1)),
            _ => return None,
        })
    }
}

fn decimal_places(value: f64) -> usize {
    let value = value.to_string();
    value.split_once('.').map_or(0, |(_, fraction)| fraction.len())
}

pub(crate) fn consumed() -> HandlerOutcome {
    HandlerOutcome { consumed: true, ..Default::default() }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::Range;

    #[test]
    fn the_maximum_is_a_reversible_step_even_between_grid_points() {
        let range = Range::new(0.0, 10.0, 3.0);
        assert_eq!(range.step_by(9.0, 1), 10.0);
        assert_eq!(range.step_by(10.0, -1), 9.0);
        let decimal = Range::new(0.0, 0.3, 0.1);
        assert_eq!(decimal.step_by(0.3, -1), 0.2);
    }
}
