//! Splitter semantics for split panes and table headers.

use crate::headless::gesture::resizable::Resizable;
use octara::prelude::*;

#[derive(Clone, Copy)]
pub struct SplitterState {
    resize: Resizable,
    axis: Orientation,
    step: f32,
}

impl SplitterState {
    pub fn new(build: &mut BuildCx<'_>, size: Binding<f32>) -> Self {
        Self::with_steps(build, size, 8.0, Some(40.0))
    }

    pub(crate) fn with_steps(build: &mut BuildCx<'_>, size: Binding<f32>, step: f32, shift_step: Option<f32>) -> Self {
        Self { resize: Resizable::new(build, size).keyboard_steps(step, shift_step), axis: Orientation::Horizontal, step }
    }

    pub fn axis(mut self, axis: Orientation) -> Self {
        self.resize = self.resize.axis(axis);
        self.axis = axis;
        self
    }

    pub(crate) fn reset_on_double_press(mut self, extent: f32) -> Self {
        self.resize = self.resize.reset_on_double_press(extent);
        self
    }

    /// Attaches resize behavior. The binding owns bounds and acceptance.
    pub fn handle<C>(self, element: El<C>) -> El<C> {
        let size = self.resize.value();
        self.resize.handle(self.part(element)).semantic_value(bind(move |read| read.get(size).round().to_string()))
    }

    pub(crate) fn bounded<C>(self, element: El<C>, bounds: impl Fn(&mut ReadCx<'_>) -> (f32, f32) + Copy + 'static) -> El<C> {
        let size = self.resize.value();
        self.resize
            .handle_with_bounds(self.part(element), move |read| Some(bounds(read)))
            .numeric_range(bind(move |read| {
                let (min, max) = bounds(read);
                NumericRange { min: min.into(), max: max.into(), value: Some(read.get(size).into()), step: Some(self.step.into()) }
            }))
            .semantic_action("set_value", "set_value(number)", move |write, args| {
                let Some(value) = args.and_then(SemanticValue::as_f64).filter(|value| value.is_finite()) else { return false };
                let (min, max) = write.read(bounds);
                write.set(size, value.clamp(min.into(), max.into()) as f32);
                true
            })
            .semantic_action("step", "step(integer)", move |write, args| {
                let Some(steps) = args.and_then(SemanticValue::as_i64) else { return false };
                let (min, max) = write.read(bounds);
                let current = write.get(size);
                write.set(size, (current + self.step * steps as f32).clamp(min, max));
                true
            })
    }

    fn part<C>(self, element: El<C>) -> El<C> {
        let orientation = match self.axis {
            Orientation::Horizontal => Orientation::Vertical,
            Orientation::Vertical => Orientation::Horizontal,
        };
        element.semantic_role(SemanticRole::Splitter).orientation(orientation)
    }
}
