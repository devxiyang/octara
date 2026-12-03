//! A wall-clock time independent of any date, time zone, or system clock.

use std::fmt;

use octara::prelude::*;

use crate::headless::{Control, PopoverState, action::interactive};

/// A time of day at minute precision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClockTime {
    hour: u8,
    minute: u8,
}

impl ClockTime {
    pub const MIDNIGHT: Self = Self { hour: 0, minute: 0 };

    pub const fn new(hour: u8, minute: u8) -> Option<Self> {
        if hour < 24 && minute < 60 { Some(Self { hour, minute }) } else { None }
    }

    pub const fn hour(self) -> u8 {
        self.hour
    }

    pub const fn minute(self) -> u8 {
        self.minute
    }

    pub const fn is_pm(self) -> bool {
        self.hour >= 12
    }

    pub const fn hour_12(self) -> u8 {
        ((self.hour + 11) % 12) + 1
    }

    fn shifted(self, minutes: i16) -> Self {
        let minute = (i16::from(self.hour) * 60 + i16::from(self.minute) + minutes).rem_euclid(24 * 60);
        Self { hour: (minute / 60) as u8, minute: (minute % 60) as u8 }
    }
}

impl fmt::Display for ClockTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeFormat {
    TwelveHour,
    TwentyFourHour,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimePart {
    Hour,
    Minute,
}

/// Edits a time through spin buttons and an optional day-period toggle.
#[derive(Clone, Copy)]
pub struct TimePickerState {
    value: Binding<ClockTime>,
    format: TimeFormat,
    popup: PopoverState,
}

impl TimePickerState {
    pub fn new(b: &mut BuildCx<'_>, value: impl Into<Control<ClockTime>>, format: TimeFormat) -> Self {
        Self { value: value.into().bind(b), format, popup: super::picker_popover(b) }
    }

    pub fn popup(self) -> PopoverState {
        self.popup
    }

    pub fn trigger<C>(self, element: El<C>) -> El<C> {
        super::picker_trigger(self.popup, element)
    }

    pub fn value(self, r: &mut ReadCx<'_>) -> ClockTime {
        r.get(self.value)
    }

    pub fn step(self, w: &mut WriteCx<'_>, part: TimePart, steps: i8) {
        let unit = match part {
            TimePart::Hour => 60,
            TimePart::Minute => 1,
        };
        let time = w.get(self.value).shifted(unit * i16::from(steps));
        w.set_if_changed(self.value, time);
    }

    /// Adds a localized spin-button editor with direct numeric entry.
    /// Up/Down step by one and PageUp/PageDown step by ten.
    pub fn field(self, b: &mut BuildCx<'_>, element: TextInput, part: TimePart) -> TextInput {
        let initial = self.format_part(part, b.sample(self.value));
        let draft = b.signal(initial);
        let composing = b.signal(false);
        b.watch(
            move |r| self.format_part(part, self.value(r)),
            move |w, text, previous| {
                if previous.is_some() {
                    w.set_if_changed(draft, text.clone());
                }
            },
        );
        let (min, max) = self.part_bounds(part);
        let commit = move |w: &mut WriteCx<'_>| {
            if !w.get(composing)
                && let Some(value) = w.with(draft, |text| parse_part(text, min, max))
            {
                self.set_part(w, part, value);
                let text = self.format_part(part, w.get(self.value));
                w.set_if_changed(draft, text);
            }
        };
        element
            .role(Role::SpinButton)
            .value(draft)
            .observe_composition(composing)
            .submit_on_enter()
            .invalid_when(move |r| r.with(draft, |text| parse_part(text, min, max).is_none()))
            .numeric_range(bind(move |r| NumericRange {
                value: r.with(draft, |text| parse_part(text, min, max).map(f64::from)),
                min: f64::from(min),
                max: f64::from(max),
                step: Some(1.0),
            }))
            .behavior_first(|behavior| {
                behavior
                    .on_input(move |w, text| w.set(draft, text.to_owned()))
                    .on_submit(commit)
                    .on(HandlerKind::Blur, move |w, _| commit(w))
                    .on_key(move |w, event| {
                        if !event.modifiers.is_empty() || w.get(composing) {
                            return false;
                        }
                        let steps = match event.key {
                            Key::Up => 1,
                            Key::Down => -1,
                            Key::PageUp => 10,
                            Key::PageDown => -10,
                            _ => return false,
                        };
                        commit(w);
                        self.step(w, part, steps);
                        let text = self.format_part(part, w.get(self.value));
                        w.set_if_changed(draft, text);
                        true
                    })
                    .handle(HandlerKind::Accessibility, move |w, event| {
                        let HandlerEvent::Accessibility(action) = event else { return HandlerOutcome::default() };
                        match action {
                            A11yAction::Increment => self.step(w, part, 1),
                            A11yAction::Decrement => self.step(w, part, -1),
                            A11yAction::SetNumericValue(value) if value.is_finite() => {
                                self.set_part(w, part, value.round().clamp(f64::from(min), f64::from(max)) as u8);
                            }
                            _ => return HandlerOutcome::default(),
                        }
                        let text = self.format_part(part, w.get(self.value));
                        w.set_if_changed(draft, text);
                        HandlerOutcome { consumed: true, ..Default::default() }
                    })
            })
    }

    /// Makes a pointer and keyboard button that increments or decrements one segment.
    pub fn step_button<C>(self, element: El<C>, part: TimePart, steps: i8) -> El<C> {
        interactive::button(element).behavior_first(|behavior| behavior.on_press(move |w| self.step(w, part, steps)))
    }

    /// Toggles AM/PM and exposes PM as the pressed state.
    pub fn period_button<C>(self, element: El<C>) -> El<C> {
        interactive::button(element)
            .checked(bind(move |r| Checked::from(self.value(r).is_pm())))
            .behavior_first(|behavior| behavior.on_press(move |w| self.step(w, TimePart::Hour, 12)))
    }

    fn part_bounds(self, part: TimePart) -> (u8, u8) {
        match (part, self.format) {
            (TimePart::Hour, TimeFormat::TwelveHour) => (1, 12),
            (TimePart::Hour, TimeFormat::TwentyFourHour) => (0, 23),
            (TimePart::Minute, _) => (0, 59),
        }
    }

    fn format_part(self, part: TimePart, time: ClockTime) -> String {
        match (part, self.format) {
            (TimePart::Hour, TimeFormat::TwelveHour) => time.hour_12().to_string(),
            (TimePart::Hour, TimeFormat::TwentyFourHour) => format!("{:02}", time.hour),
            (TimePart::Minute, _) => format!("{:02}", time.minute),
        }
    }

    fn set_part(self, w: &mut WriteCx<'_>, part: TimePart, value: u8) {
        let time = w.get(self.value);
        let next = match (part, self.format) {
            (TimePart::Hour, TimeFormat::TwelveHour) => ClockTime { hour: value % 12 + 12 * u8::from(time.is_pm()), ..time },
            (TimePart::Hour, TimeFormat::TwentyFourHour) => ClockTime { hour: value, ..time },
            (TimePart::Minute, _) => ClockTime { minute: value, ..time },
        };
        w.set_if_changed(self.value, next);
    }
}

fn parse_part(text: &str, min: u8, max: u8) -> Option<u8> {
    text.trim().parse::<u8>().ok().filter(|value| (min..=max).contains(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_wraps_at_midnight_and_formats_noon() {
        assert_eq!(ClockTime::MIDNIGHT.shifted(-1), ClockTime::new(23, 59).unwrap());
        assert_eq!(ClockTime::new(23, 59).unwrap().shifted(1), ClockTime::MIDNIGHT);
        assert_eq!(ClockTime::MIDNIGHT.hour_12(), 12);
        assert!(ClockTime::new(12, 0).unwrap().is_pm());
        assert!(ClockTime::new(24, 0).is_none());
    }
}
