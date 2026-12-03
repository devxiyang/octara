use crate::{
    KitLocale, TOUCH_TARGET,
    theme::{
        builder::{Root, impl_styled},
        parts::focus_outline,
    },
};
use octara::prelude::*;
use octara_headless::{Control, SliderState, core::numeric::Range};
use std::sync::Arc;

const THUMB_DIAMETER: f32 = 16.0;
const RAIL_HEIGHT: f32 = 4.0;

/// A horizontal slider with keyboard stepping and drag cancellation.
#[must_use]
pub struct Slider {
    root: Root,
    value: Control<f64>,
    min: f64,
    max: f64,
    step: f64,
    label: Option<Prop<Arc<str>>>,
}

#[ui]
pub fn slider(value: impl Into<Control<f64>>) -> Slider {
    Slider { root: Root::default(), value: value.into(), min: 0.0, max: 1.0, step: 0.01, label: None }
}

impl Slider {
    /// Sets the inclusive bounds of the slider.
    pub fn range(mut self, min: f64, max: f64) -> Self {
        self.min = min;
        self.max = max;
        self
    }

    pub fn step(mut self, step: f64) -> Self {
        self.step = step;
        self
    }

    pub fn test_id(mut self, id: impl Into<String>) -> Self {
        let id = id.into();
        self.root = self.root.configure(move |el| el.test_id(id));
        self
    }

    pub fn label(mut self, label: impl IntoProp<Arc<str>>) -> Self {
        self.label = Some(label.into_prop());
        self
    }

    pub fn disabled(mut self, disabled: impl IntoProp<bool>) -> Self {
        let disabled = disabled.into_prop();
        self.root = self.root.configure(move |el| el.disabled(disabled));
        self
    }

    pub fn build(self, b: &mut BuildCx<'_>) -> El {
        let Self { root, value, min, max, step, label } = self;
        let state = SliderState::new(b, value, Range::new(min, max, step));
        let track = canvas(move |r, canvas| {
            let octara::Size { width, height } = canvas.size();
            let fraction = ((state.value(r) - min) / (max - min)) as f32;
            let thumb_radius = THUMB_DIAMETER / 2.0;
            let rail_radius = RAIL_HEIGHT / 2.0;
            let travel = (width - THUMB_DIAMETER).max(0.0);
            let rail = Rect::new(thumb_radius, height / 2.0 - rail_radius, travel, RAIL_HEIGHT);
            let filled = Rect { w: travel * fraction, ..rail };
            canvas.fill(&Path::rounded_rect(rail, rail_radius), ColorToken::SurfacePressed);
            canvas.fill(&Path::rounded_rect(filled, rail_radius), ColorToken::Accent);
            canvas.fill(&Path::circle(point(rail.x + filled.w, height / 2.0), thumb_radius), ColorToken::Accent);
        });
        let label = label.unwrap_or_else(|| KitLocale::get(b).value.into_prop());
        let track = focus_outline(track)
            .label(label)
            .w_full()
            .min_w(THUMB_DIAMETER)
            .min_h(sp(7.0))
            .when(When::Touch, |p| p.min_w(TOUCH_TARGET).min_h(TOUCH_TARGET))
            .border_color(Color::TRANSPARENT)
            .rounded(RadiusToken::Md);
        root.apply(state.slider_with_thumb(track, THUMB_DIAMETER))
    }
}

impl_styled!(Slider);

impl IntoView for Slider {
    fn into_view(self) -> View {
        scoped(move |b| self.build(b))
    }

    fn with_component(mut self, component: Component) -> Self {
        self.root = self.root.configure(move |element| element.with_component(component));
        self
    }
}
