//! Calendar, clock, and color state shared by picker presentations.

mod calendar;
mod clock;
mod color;

pub use calendar::{Date, DatePickerState, Weekday};
pub use clock::{ClockTime, TimeFormat, TimePart, TimePickerState};
pub use color::{ColorChannel, ColorPickerState, InvalidHexColor, Rgba8};

use crate::headless::{Control, PopoverState};
use octara::prelude::*;

fn picker_popover(b: &mut BuildCx<'_>) -> PopoverState {
    PopoverState::new(b, Control::Uncontrolled(false)).focus_trap(FocusTrapFeatures::INITIAL_FOCUS | FocusTrapFeatures::RESTORE_FOCUS)
}

fn picker_trigger<C>(popover: PopoverState, el: El<C>) -> El<C> {
    popover.button(el).behavior_first(|behavior| {
        behavior.on_key(move |w, event| {
            if event.key == Key::Down && (event.modifiers - Modifiers::ALT).is_empty() {
                popover.set_open(w, true);
                true
            } else {
                false
            }
        })
    })
}
