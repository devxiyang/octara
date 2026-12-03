//! Gregorian calendar arithmetic and a bounded date selection controller.

use std::fmt;

use octara::prelude::*;

use crate::headless::{Control, PopoverState, action::interactive, core::id::Id};

/// A Gregorian civil date independent of the system clock and time zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    year: u16,
    month: u8,
    day: u8,
}

impl Date {
    pub const MIN: Self = Self { year: 1, month: 1, day: 1 };
    pub const MAX: Self = Self { year: 9999, month: 12, day: 31 };

    /// Constructs a valid date in the inclusive year range 1 through 9999.
    pub const fn new(year: u16, month: u8, day: u8) -> Option<Self> {
        if year == 0 || year > 9999 || month == 0 || month > 12 || day == 0 || day > days_in_month(year, month) {
            return None;
        }
        Some(Self { year, month, day })
    }

    pub const fn year(self) -> u16 {
        self.year
    }

    pub const fn month(self) -> u8 {
        self.month
    }

    pub const fn day(self) -> u8 {
        self.day
    }

    pub fn weekday(self) -> Weekday {
        let years = usize::from(self.year - 1);
        let previous_years = 365 * years + years / 4 - years / 100 + years / 400;
        let previous_months: usize = (1..self.month).map(|month| usize::from(days_in_month(self.year, month))).sum();
        Weekday::ALL[(previous_years + previous_months + usize::from(self.day - 1)) % 7]
    }

    fn first_of_month(self) -> Self {
        Self { day: 1, ..self }
    }

    fn shift_months(self, months: i32) -> Self {
        let month_index = ((i32::from(self.year) - 1) * 12 + i32::from(self.month) - 1 + months).clamp(0, 9999 * 12 - 1);
        let year = (month_index / 12 + 1) as u16;
        let month = (month_index % 12 + 1) as u8;
        Self { year, month, day: self.day.min(days_in_month(year, month)) }
    }

    // Calendar positions and key movements only need shifts of up to 41 days.
    fn shift_days(mut self, days: i8) -> Option<Self> {
        for _ in 0..days.unsigned_abs() {
            if days > 0 {
                if self.day < days_in_month(self.year, self.month) {
                    self.day += 1;
                } else if self != Self::MAX {
                    self = self.shift_months(1).first_of_month();
                } else {
                    return None;
                }
            } else if self.day > 1 {
                self.day -= 1;
            } else if self != Self::MIN {
                self = self.shift_months(-1);
                self.day = days_in_month(self.year, self.month);
            } else {
                return None;
            }
        }
        Some(self)
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

const fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        2 => {
            if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// A day of the week in ISO weekday order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Weekday {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl Weekday {
    pub const ALL: [Self; 7] = [Self::Monday, Self::Tuesday, Self::Wednesday, Self::Thursday, Self::Friday, Self::Saturday, Self::Sunday];

    pub fn index(self, first: Self) -> usize {
        (self as usize + 7 - first as usize) % 7
    }
}

/// A date picker whose active day is independent of the selected day while browsing.
#[derive(Clone, Copy)]
pub struct DatePickerState {
    id: Id,
    value: Binding<Date>,
    cursor: Signal<Date>,
    month: ReadSignal<Date>,
    popup: PopoverState,
    min: Date,
    max: Date,
    first_weekday: Weekday,
    rtl: bool,
}

impl DatePickerState {
    #[track_caller]
    pub fn new(
        b: &mut BuildCx<'_>,
        value: impl Into<Control<Date>>,
        bounds: std::ops::RangeInclusive<Date>,
        first_weekday: Weekday,
    ) -> Self {
        let (min, max) = bounds.into_inner();
        assert!(min <= max, "date bounds must be ordered");
        let value = value.into().bind(b);
        let initial = b.sample(value).clamp(min, max);
        let cursor = b.signal(initial);
        let month = b.memo(move |r| r.get(cursor).first_of_month());
        let popup = super::picker_popover(b);
        let state = Self { id: Id::new(), value, cursor, month, popup, min, max, first_weekday, rtl: false };
        b.watch(
            move |r| (r.get(value), popup.is_open(r)),
            move |w, (value, open), _| {
                if *open {
                    w.set_if_changed(cursor, (*value).clamp(min, max));
                }
            },
        );
        state
    }

    /// Mirrors horizontal keyboard navigation for a right-to-left calendar.
    pub fn right_to_left(mut self, rtl: bool) -> Self {
        self.rtl = rtl;
        self
    }

    pub fn popup(self) -> PopoverState {
        self.popup
    }

    pub fn trigger<C>(self, element: El<C>) -> El<C> {
        super::picker_trigger(self.popup, element)
    }

    pub fn cursor(self, read: &mut ReadCx<'_>) -> Date {
        read.get(self.cursor)
    }

    pub fn value(self, read: &mut ReadCx<'_>) -> Date {
        read.get(self.value)
    }

    /// The first day of the currently displayed month.
    pub fn month(self, read: &mut ReadCx<'_>) -> Date {
        read.get(self.month)
    }

    /// Returns the date at a row-major cell in the visible six-week calendar.
    pub fn day_at(self, read: &mut ReadCx<'_>, index: usize) -> Option<Date> {
        if index >= 42 {
            return None;
        }
        let first = self.month(read);
        let days = index as i8 - first.weekday().index(self.first_weekday) as i8;
        first.shift_days(days)
    }

    pub fn calendar<C>(self, element: El<C>) -> El<C> {
        element
            .role(Role::Grid)
            .focusable()
            .active_descendant(bind(move |r| {
                let current = self.cursor(r);
                let slot = usize::from(current.day - 1) + current.first_of_month().weekday().index(self.first_weekday);
                Some(self.day_id(slot))
            }))
            .behavior_first(|behavior| behavior.on_key(move |w, event| self.calendar_key(w, event)))
    }

    pub fn day<C>(self, element: El<C>, index: usize) -> El<C> {
        interactive::data_interactive(element)
            .id(self.day_id(index))
            .role(Role::GridCell)
            .preserve_focus_on_press()
            .disabled_when(bind(move |r| self.day_at(r, index).is_none_or(|day| !self.accepts(day))))
            .selected(bind(move |r| self.day_at(r, index) == Some(self.value(r))))
            .behavior_first(|behavior| {
                behavior.on_press(move |w| {
                    if let Some(date) = w.read(|r| self.day_at(r, index)) {
                        self.choose(w, date);
                    }
                })
            })
    }

    pub fn previous_month<C>(self, element: El<C>) -> El<C> {
        self.month_control(element, -1)
    }

    pub fn next_month<C>(self, element: El<C>) -> El<C> {
        self.month_control(element, 1)
    }

    pub fn choose(self, w: &mut WriteCx<'_>, date: Date) {
        if self.accepts(date) {
            w.set_if_changed(self.value, date);
            self.popup.set_open(w, false);
        }
    }

    fn accepts(self, date: Date) -> bool {
        (self.min..=self.max).contains(&date)
    }

    fn month_control<C>(self, element: El<C>, direction: i32) -> El<C> {
        interactive::button(element)
            .preserve_focus_on_press()
            .disabled_when(bind(move |r| {
                let cursor = self.cursor(r);
                let bound = if direction < 0 { self.min } else { self.max };
                cursor.first_of_month() == bound.first_of_month()
            }))
            .behavior_first(|behavior| {
                behavior.on_press(move |w| {
                    let next = w.get(self.cursor).shift_months(direction).clamp(self.min, self.max);
                    w.set_if_changed(self.cursor, next);
                })
            })
    }

    fn day_id(self, index: usize) -> String {
        self.id.part(&format!("day-{index}"))
    }

    fn calendar_key(self, w: &mut WriteCx<'_>, event: &KeyEvent) -> bool {
        if !event.modifiers.is_empty() && !(event.modifiers == Modifiers::SHIFT && matches!(event.key, Key::PageUp | Key::PageDown)) {
            return false;
        }
        let date = w.get(self.cursor);
        let axis = if self.rtl { -1 } else { 1 };
        let day_offset = |days| date.shift_days(days).unwrap_or(if days < 0 { Date::MIN } else { Date::MAX });
        let months = if event.modifiers.contains(Modifiers::SHIFT) { 12 } else { 1 };
        let target = match event.key {
            Key::Up => day_offset(-7),
            Key::Down => day_offset(7),
            Key::Left => day_offset(-axis),
            Key::Right => day_offset(axis),
            Key::Home => day_offset(-(date.weekday().index(self.first_weekday) as i8)),
            Key::End => day_offset(6 - date.weekday().index(self.first_weekday) as i8),
            Key::PageUp => date.shift_months(-months),
            Key::PageDown => date.shift_months(months),
            Key::Enter | Key::Space => {
                if !event.repeat {
                    self.choose(w, date);
                }
                return true;
            }
            _ => return false,
        };
        w.set_if_changed(self.cursor, target.clamp(self.min, self.max));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates_handle_century_leap_days_and_year_rollover() {
        let leap = Date::new(2000, 2, 29).unwrap();
        assert_eq!(leap.weekday(), Weekday::Tuesday);
        assert_eq!(leap.shift_months(12), Date::new(2001, 2, 28).unwrap());
        assert!(Date::new(1900, 2, 29).is_none());
        assert_eq!(Date::new(1999, 12, 31).unwrap().shift_days(1), Date::new(2000, 1, 1));
        assert_eq!(Date::MIN.shift_days(-1), None);
        assert_eq!(Date::MAX.shift_days(1), None);
    }
}
