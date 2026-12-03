use super::{
    Rgba8,
    parts::{PickerParts, picker_locale, picker_methods},
};
use crate::{
    TOUCH_TARGET,
    input::{range::slider, test_part},
    overlay::popover::PopupOptions,
    theme::{
        builder::{Root, impl_styled},
        parts::{editor_style, focus_outline},
    },
};
use octara::prelude::*;
use octara_headless::{
    Control,
    input::pickers::{ColorChannel, ColorPickerState},
};

/// An RGBA picker with a hexadecimal editor, channel sliders, and optional preset swatches.
#[must_use]
pub struct ColorPicker {
    root: Root,
    parts: PickerParts,
    value: Control<Rgba8>,
    presets: Vec<Rgba8>,
}

#[ui]
pub fn color_picker(value: impl Into<Control<Rgba8>>) -> ColorPicker {
    ColorPicker { root: Root::default(), parts: PickerParts::default(), value: value.into(), presets: Vec::new() }
}

impl ColorPicker {
    picker_methods!();

    pub fn presets(mut self, presets: impl AsRef<[Rgba8]>) -> Self {
        self.presets = presets.as_ref().to_vec();
        self
    }

    pub fn build(self, b: &mut BuildCx<'_>) -> El {
        let Self { root, parts, value, presets } = self;
        let locale = picker_locale(b);
        let state = ColorPickerState::new(b, value);
        let preview = el()
            .size(sp(4.0))
            .shrink(0.0)
            .rounded(RadiusToken::Sm)
            .border(1)
            .border_color(ColorToken::Border)
            .bg(bind(move |r| Fill::Solid(Color::from(state.value(r)).into())))
            .a11y_hidden();
        let trigger = state.trigger(parts.trigger(move |r| state.value(r).to_string()).child(preview));
        parts.overlay(b, state.popup(), root.apply(trigger), col, move |b, id, panel| {
            let editor = test_part(editor_style(input()), id, "hex")
                .label(locale.hexadecimal)
                .placeholder("#RRGGBB")
                .w_full()
                .min_w(0)
                .rounded(Radius::Concentric)
                .autofocus();
            let channels =
                [(ColorChannel::Red, "red"), (ColorChannel::Green, "green"), (ColorChannel::Blue, "blue"), (ColorChannel::Alpha, "alpha")];
            let sliders = channels
                .into_iter()
                .zip(locale.channels)
                .map(|((channel, suffix), label)| {
                    let binding = state.channel(b, channel);
                    let slider = slider(binding).range(0.0, 255.0).step(1.0).label(label).basis(0).grow(2.0).min_w(sp(24.0)).build(b);
                    row()
                        .align(AlignItems::Center)
                        .gap(sp(2.0))
                        .child(text(label).grow(1.0).min_w(0).text_size(FontSizeToken::Sm).a11y_hidden())
                        .child(test_part(slider, id, suffix))
                })
                .collect::<Vec<_>>();
            let swatches = row().gap(sp(1.0)).wrap(FlexWrap::Wrap).children(presets.iter().copied().enumerate().map(|(index, color)| {
                state.swatch(
                    test_part(focus_outline(el()), id, &format!("swatch-{index}"))
                        .label(color.to_string())
                        .size(sp(6.0))
                        .when(When::Touch, |p| p.size(TOUCH_TARGET))
                        .rounded(Radius::Concentric)
                        .bg(Color::from(color))
                        .border_color(ColorToken::Border)
                        .when(State::CHECKED, |p| p.ring(2).ring_color(ColorToken::Accent)),
                    color,
                )
            }));
            let editor = state.hex_input(b, editor);
            panel.child(editor).children((!presets.is_empty()).then_some(swatches)).children(sliders)
        })
    }
}

impl_styled!(ColorPicker);

impl IntoView for ColorPicker {
    fn into_view(self) -> View {
        scoped(move |b| self.build(b))
    }

    fn with_component(mut self, component: Component) -> Self {
        self.root = self.root.configure(move |element| element.with_component(component));
        self
    }
}
