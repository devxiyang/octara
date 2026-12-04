//! Themed controls, layout surfaces, and interaction components for Octara.
//!
//! Constructors return fluent builders. Style the component root with
//! `Styled` and pass the builder directly into a view. Kit delegates behavior to
//! [headless] and composes it with the current window theme.

#[cfg(test)]
extern crate self as octara_kit;
#[cfg(all(test, feature = "themed", not(target_arch = "wasm32")))]
mod tests;

#[cfg(feature = "themed")]
use octara::prelude::{ReadCx, RowSignal};

#[cfg(all(unix, feature = "devtools"))]
pub mod devtools;
// Private helpers used by the themed widgets can be dormant in a headless build.
#[cfg(feature = "headless")]
#[cfg_attr(not(feature = "themed"), allow(dead_code))]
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
pub use crate::headless::{
    core::{
        close::close_button,
        collection::{Choice, Collection},
        control::Control,
        numeric::Range,
    },
    data::{
        split_pane::{Pane, SplitPaneOptions, SplitPaneState, SplitPaneValue},
        tree_view::TreeItem,
    },
    gesture::SwipeDirection,
    nav::tabs::{Activation, Orientation},
};

#[cfg(feature = "themed")]
pub use action::{
    button::{Button, ButtonVariant, ControlSize, button},
    icon_button::{IconButton, icon_button},
    toggle_button::{ToggleButton, toggle_button},
};
#[cfg(feature = "themed")]
pub use data::*;
#[cfg(feature = "themed")]
pub use input::{
    checkbox::{Checkbox, checkbox},
    choices::{ListboxState, Select, SelectSearch, SelectSource, choice_row, select},
    forms::{FormRow, FormRowInfo, FormSection, RadioGroup, form_row, form_section, radio_group},
    range::{Slider, slider},
    search_field::{SearchField, search_field},
    secure_field::{SecureField, secure_field},
    switch::{Switch, switch},
    text_area::{TextArea, text_area},
    text_field::{TextField, text_field},
};
#[cfg(feature = "themed")]
pub use nav::*;
#[cfg(feature = "themed")]
pub use overlay::*;
#[cfg(feature = "themed")]
pub use theme::locale::{KitLocale, KitLocaleKey};

#[cfg(feature = "themed")]
pub(crate) use action::button::TOUCH_TARGET;

#[cfg(feature = "themed")]
fn row_value<T: 'static, U: Default>(row: RowSignal<T>, read: &mut ReadCx<'_>, project: impl FnOnce(&T) -> U) -> U {
    read.try_with(row, project).unwrap_or_default()
}
