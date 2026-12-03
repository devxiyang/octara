use super::{
    ClockTime, TimeFormat,
    parts::{PickerParts, picker_locale, picker_methods},
};
use crate::headless::{
    Control,
    input::pickers::{TimePart, TimePickerState},
};
use crate::{
    action::button::{ButtonVariant, Size},
    icon_button,
    input::test_part,
    overlay::popover::PopupOptions,
    theme::{
        builder::{Root, impl_styled},
        parts::{button_part, editor_style},
    },
};
use octara::prelude::*;

/// An hour and minute editor with localized clock formatting and accessible steppers.
#[must_use]
pub struct TimePicker {
    root: Root,
    parts: PickerParts,
    value: Control<ClockTime>,
}

#[ui]
pub fn time_picker(value: impl Into<Control<ClockTime>>) -> TimePicker {
    TimePicker { root: Root::default(), parts: PickerParts::default(), value: value.into() }
}

impl TimePicker {
    picker_methods!();

    pub fn build(self, b: &mut BuildCx<'_>) -> El {
        let Self { root, parts, value } = self;
        let locale = picker_locale(b);
        let state = TimePickerState::new(b, value, locale.time_format);
        let trigger = state.trigger(parts.trigger(move |r| locale.format_time(state.value(r))));
        parts.overlay(b, state.popup(), root.apply(trigger), row, move |b, id, panel| {
            let hours = time_segment(b, id, state, TimePart::Hour, [locale.hour, locale.increment_hour, locale.decrement_hour]);
            let minutes = time_segment(b, id, state, TimePart::Minute, [locale.minute, locale.increment_minute, locale.decrement_minute]);
            let period = (locale.time_format == TimeFormat::TwelveHour).then(|| {
                let button = button_part(
                    row().child(text(move |r: &mut ReadCx<'_>| locale.format_period(state.value(r))).min_w(0)),
                    Size::Sm,
                    ButtonVariant::Secondary,
                );
                state.period_button(
                    test_part(button, id, "period")
                        .label(locale.period)
                        .a11y_value(move |r: &mut ReadCx<'_>| locale.format_period(state.value(r)).to_owned()),
                )
            });
            let (before, after) = if locale.period_before_time { (period, None) } else { (None, period) };
            panel
                .align(AlignItems::Center)
                .children(before)
                .child(hours)
                .child(text(locale.time_separator).a11y_hidden())
                .child(minutes)
                .children(after)
        })
    }
}

impl_styled!(TimePicker);

impl IntoView for TimePicker {
    fn into_view(self) -> View {
        scoped(move |b| self.build(b))
    }

    fn with_component(mut self, component: Component) -> Self {
        self.root = self.root.configure(move |element| element.with_component(component));
        self
    }
}

fn time_segment(b: &mut BuildCx<'_>, id: Option<&str>, state: TimePickerState, part: TimePart, labels: [&str; 3]) -> El {
    let [label, increment, decrement] = labels.map(str::to_owned);
    let (suffix, first) = if part == TimePart::Hour { ("hour", true) } else { ("minute", false) };
    let editor = test_part(editor_style(input()), id, suffix)
        .label(label)
        .keyboard_type(KeyboardType::Number)
        .w(sp(14.0))
        .tabular_nums(true)
        .text_align(TextAlign::Center)
        .rounded(Radius::Concentric);
    let editor = if first { editor.autofocus() } else { editor };
    let up = test_part(icon_button(crate::icons::CARET_UP).label(increment).build(), id, &format!("{suffix}-increment"));
    let down = test_part(icon_button(crate::icons::CARET_DOWN).label(decrement).build(), id, &format!("{suffix}-decrement"));
    col()
        .align(AlignItems::Center)
        .gap(sp(1.0))
        .child(state.step_button(up, part, 1))
        .child(state.field(b, editor, part))
        .child(state.step_button(down, part, -1))
}
