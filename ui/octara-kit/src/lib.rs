//! Themed controls, layout surfaces, and interaction components for Octara.
//!
//! Constructors return fluent builders. Style the component root with
//! `Styled` and pass the builder directly into a view. Kit delegates behavior to
//! [headless] and composes it with the current window theme.

#[cfg(feature = "themed")]
use octara::prelude::{ReadCx, RowSignal};

#[cfg(all(unix, feature = "devtools"))]
pub mod devtools;
#[cfg(feature = "headless")]
pub mod headless;
#[cfg(feature = "icons")]
pub mod icons;
#[cfg(feature = "svg")]
pub mod svg;

#[cfg(feature = "themed")]
pub mod action;
#[cfg(feature = "themed")]
pub mod data;
#[cfg(feature = "themed")]
pub mod input;
#[cfg(feature = "themed")]
pub mod nav;
#[cfg(feature = "themed")]
pub mod overlay;
#[cfg(feature = "themed")]
pub mod theme;

#[cfg(feature = "headless")]
pub use crate::headless::{Pane, SplitPaneOptions, SplitPaneState, SplitPaneValue};

#[cfg(feature = "themed")]
pub use action::{
    Tone,
    button::{Button, ButtonVariant, Size, button},
    button_group::{ButtonGroup, button_group},
    icon_button::{IconButton, icon_button},
    toggle_button::{ToggleButton, toggle_button},
};
#[cfg(feature = "themed")]
pub use data::*;
#[cfg(feature = "themed")]
pub use input::{
    checkbox::{Checkbox, checkbox},
    choices::{Combobox, ComboboxState, ListboxState, Select, choice_row, combobox, select},
    file_dropzone::{FileDropzone, file_dropzone},
    form::{FieldError, Form, FormDefinition, FormField, FormState, FormSubmit, ValidatedField, form, form_field, form_submit},
    forms::{Field, FieldInfo, Fieldset, RadioGroup, field, fieldset, radio_group},
    password_field::{PasswordField, password_field},
    pickers::{
        ClockTime, ColorPicker, Date, DateOrder, DatePicker, InvalidHexColor, PickerLocale, Rgba8, TimeFormat, TimePicker, Weekday,
        color_picker, date_picker, time_picker,
    },
    range::{NumberField, Slider, number_field, slider},
    search_field::{SearchField, search_field},
    switch::{Switch, switch},
    text_area::{TextArea, text_area},
    text_field::{TextField, text_field},
};
#[cfg(feature = "themed")]
pub use nav::*;
#[cfg(feature = "themed")]
pub use overlay::*;
#[cfg(feature = "themed")]
pub use theme::locale::KitLocale;

#[cfg(feature = "themed")]
pub(crate) use action::button::TOUCH_TARGET;

#[cfg(feature = "themed")]
fn row_value<T: 'static, U: Default>(row: RowSignal<T>, read: &mut ReadCx<'_>, project: impl FnOnce(&T) -> U) -> U {
    read.try_with(row, project).unwrap_or_default()
}
