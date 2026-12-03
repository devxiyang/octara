use super::{
    Date, PickerLocale,
    parts::{PickerParts, picker_locale, picker_methods},
};
use crate::headless::{Control, input::pickers::DatePickerState};
use crate::{
    TOUCH_TARGET, icon_button,
    input::test_part,
    overlay::popover::PopupOptions,
    theme::{
        builder::{Root, impl_styled},
        parts::focus_outline,
    },
};
use octara::prelude::*;
use std::ops::RangeInclusive;

/// A Gregorian calendar with inclusive bounds and keyboard navigation.
#[must_use]
pub struct DatePicker {
    root: Root,
    parts: PickerParts,
    value: Control<Date>,
    bounds: RangeInclusive<Date>,
}

#[ui]
pub fn date_picker(value: impl Into<Control<Date>>) -> DatePicker {
    DatePicker { root: Root::default(), parts: PickerParts::default(), value: value.into(), bounds: Date::MIN..=Date::MAX }
}

impl DatePicker {
    picker_methods!();

    pub fn bounds(mut self, bounds: RangeInclusive<Date>) -> Self {
        self.bounds = bounds;
        self
    }

    pub fn build(self, b: &mut BuildCx<'_>) -> El {
        let Self { root, parts, value, bounds } = self;
        let locale = picker_locale(b);
        let state = DatePickerState::new(b, value, bounds, locale.first_weekday).right_to_left(locale.right_to_left);
        let trigger = state.trigger(parts.trigger(move |r| locale.format_date(state.value(r))));
        parts.overlay(b, state.popup(), root.apply(trigger), col, move |_, id, panel| calendar_panel(panel, id, state, locale))
    }
}

impl_styled!(DatePicker);

impl IntoView for DatePicker {
    fn into_view(self) -> View {
        scoped(move |b| self.build(b))
    }

    fn with_component(mut self, component: Component) -> Self {
        self.root = self.root.configure(move |element| element.with_component(component));
        self
    }
}

fn calendar_panel(panel: El, id: Option<&str>, state: DatePickerState, locale: PickerLocale) -> El {
    let (previous, next, direction) = if locale.right_to_left {
        (crate::icons::CARET_RIGHT, crate::icons::CARET_LEFT, FlexDirection::RowReverse)
    } else {
        (crate::icons::CARET_LEFT, crate::icons::CARET_RIGHT, FlexDirection::Row)
    };
    let caption = test_part(text(move |r: &mut ReadCx<'_>| locale.format_month(state.month(r))), id, "month")
        .role(Role::Heading)
        .live(Live::Polite)
        .min_w(0)
        .grow(1.0)
        .text_align(TextAlign::Center)
        .text_weight(600);
    let navigation = row()
        .direction(direction)
        .align(AlignItems::Center)
        .child(state.previous_month(test_part(icon_button(previous).label(locale.previous_month).build(), id, "previous-month")))
        .child(caption)
        .child(state.next_month(test_part(icon_button(next).label(locale.next_month).build(), id, "next-month")));

    let weekdays = row().direction(direction).role(Role::Row).children((0..7).map(|offset| {
        let weekday = locale.weekdays[(locale.first_weekday as usize + offset) % 7];
        text(weekday)
            .role(Role::ColumnHeader)
            .min_w(0)
            .grow(1.0)
            .basis(0)
            .text_align(TextAlign::Center)
            .text_size(FontSizeToken::Xs)
            .text_color(ColorToken::TextMuted)
    }));
    let calendar = test_part(focus_outline(state.calendar(col())), id, "calendar")
        .autofocus()
        .label(move |r: &mut ReadCx<'_>| locale.format_month(state.month(r)))
        .border_color(Color::TRANSPARENT)
        .rounded(Radius::Concentric)
        .child(weekdays)
        .children((0..6).map(|week| {
            row().direction(direction).role(Role::Row).children((0..7).map(|day| calendar_day(id, state, locale, week * 7 + day)))
        }));
    panel.text_direction(if locale.right_to_left { Direction::Rtl } else { Direction::Ltr }).child(navigation).child(calendar)
}

fn calendar_day(id: Option<&str>, state: DatePickerState, locale: PickerLocale, index: usize) -> El {
    let label = text(move |r: &mut ReadCx<'_>| state.day_at(r, index).map_or_else(String::new, |date| date.day().to_string()));
    let cell = test_part(row(), id, &format!("day-{index}"))
        .label(move |r: &mut ReadCx<'_>| state.day_at(r, index).map_or_else(String::new, |date| locale.format_date(date)))
        .basis(0)
        .grow(1.0)
        .min_w(sp(8.0))
        .py(sp(2.0))
        .when(When::Touch, |p| p.min_h(TOUCH_TARGET).min_w(TOUCH_TARGET))
        .align(AlignItems::Center)
        .justify(JustifyContent::Center)
        .rounded(Radius::Concentric)
        .text_size(FontSizeToken::Sm)
        .style_with(move |r, p| {
            let date = state.day_at(r, index);
            let cursor = state.cursor(r);
            if date == Some(cursor) {
                p.bg(ColorToken::SurfacePressed).ring(1.0).ring_color(ColorToken::Focus)
            } else if date.is_some_and(|date| date.month() != cursor.month()) {
                p.text_color(ColorToken::TextMuted)
            } else {
                p
            }
        })
        .when(State::HOVER, |p| p.bg(ColorToken::SurfaceHover))
        .when(State::SELECTED, |p| p.text_color(ColorToken::Accent).text_weight(700))
        .disabled_style(|p| p.opacity(0.4))
        .child(label.min_w(0));
    state.day(cell, index)
}
