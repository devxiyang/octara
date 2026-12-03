//! Unstyled interaction parts built on the Octara authoring facade.
//!
//! Controllers are stored in their owning build scope. Pass your actual elements
//! to the parts and use Octara's styling API to configure their appearance.
//!
//! ```
//! use octara::prelude::*;
//! use octara_kit::headless::input::checkbox::CheckboxState;
//!
//! fn toolbar(build: &mut BuildCx<'_>) -> El {
//!     CheckboxState::new(build, false).checkbox(text("Pin item"))
//! }
//! ```

pub mod action;
pub mod core;
pub mod data;
pub mod gesture;
pub mod input;
pub mod nav;
pub mod overlay;

pub use action::toggle::ToggleState;
pub use core::{
    collection::{Choice, Collection, Navigation, RovingFocus, SelectionModel, Typeahead},
    control::Control,
    overlay::{AnchorPosition, DismissableLayer, FocusScope},
};
pub use data::{
    data_table::DataTableState,
    progress::ProgressState,
    split_pane::{Pane, SplitPaneOptions, SplitPaneState, SplitPaneValue},
    tree_view::TreeViewState,
};
pub use gesture::{Draggable, Droppable, PullToRefresh, Resizable, Sortable, SortablePreview, SwipeDirection, Swipeable, drag_ghost};
pub use input::{
    checkbox::CheckboxState,
    combobox::ComboboxState,
    field::{FieldState, FieldsetState},
    listbox::ListboxState,
    number_field::NumberFieldState,
    radio_group::RadioGroupState,
    slider::SliderState,
    switch::SwitchState,
};
pub use nav::{disclosure::DisclosureState, tabs::TabsState};
pub use overlay::{
    command_palette::CommandPaletteState,
    dialog::DialogState,
    menu::{ContextMenuState, MenuSection, MenuState},
    popover::{PopoverGroup, PopoverState},
    slide_over::{BottomSheetState, DrawerSide, DrawerState},
    toast::ToastQueue,
};
