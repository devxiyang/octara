use crate::headless::{core::control::Control, core::numeric::Range, input::slider::SliderState};
use crate::{
    KitLocale, TOUCH_TARGET,
    theme::{
        builder::{Root, impl_styled},
        parts::focus_outline,
    },
};
use octara::prelude::*;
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
        let position = b.memo(move |read| ((state.value(read) - min) / (max - min)) as f32);
        let radius = THUMB_DIAMETER / 2.0;
        let motion = Animation::snappy_with(0.18, 0.0);
        let tint = |read: &mut ReadCx<'_>, env: Env, style: StylePatch| {
            style.background(if read.get(env.appears_active) { ColorToken::Accent } else { ColorToken::LabelTertiary })
        };
        let rail = hstack()
            .absolute()
            .left(radius)
            .right(radius)
            .height(RAIL_HEIGHT)
            .shape(Shape::Capsule)
            .background(ColorToken::FillPressed)
            .child(
                hstack()
                    .shape(Shape::Capsule)
                    .height(RAIL_HEIGHT)
                    .style_with(move |read, style| style.width(fraction(read.get(position))))
                    .style_in_env(tint)
                    .animation(Animation::fade(0.16))
                    .layout_animation(motion),
            );
        let thumb = hstack()
            .absolute()
            .size(THUMB_DIAMETER)
            .shape(Shape::Circle)
            .background(Color::WHITE)
            .border(1.0)
            .border_color(Color::TRANSPARENT)
            .light(|style| style.border_color(ColorToken::Border))
            .shadow(Elevation::Subtle)
            .style(StyleProp::PressedAncestorScale([1.12, 1.12]))
            .animation(motion)
            .layout_animation(motion)
            .style_with(move |read, style| {
                let fraction = read.get(position);
                style.left(calc(fraction, -THUMB_DIAMETER * fraction))
            });
        let track = hstack().relative().align(Align::Center).child(rail).child(thumb);
        let label = label.unwrap_or_else(|| KitLocale::get(b).value.into_prop());
        let track = focus_outline(track)
            .label(label)
            .fill_width()
            .min_width(THUMB_DIAMETER)
            .min_height(spacing_steps(7.0))
            .for_input_mode(InputMode::Touch, |p| p.min_width(TOUCH_TARGET).min_height(TOUCH_TARGET))
            .border_color(Color::TRANSPARENT)
            .corner_radius(RadiusToken::Medium);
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
