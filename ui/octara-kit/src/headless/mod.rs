//! Unstyled interaction parts built on the Octara authoring facade.
//!
//! Controllers are stored in their owning build scope. Pass your actual elements
//! to the parts and use Octara's styling API to configure their appearance.
//!
pub(crate) mod action;
pub(crate) mod core;
pub(crate) mod data;
pub(crate) mod gesture;
pub(crate) mod input;
pub(crate) mod nav;
pub(crate) mod overlay;

pub use core::collection::{RovingFocus, SelectionModel};
pub use data::tree_view::{TreeItem, TreeViewState};
pub use gesture::{Resizable, Sortable, Swipeable};
pub use input::{checkbox::CheckboxState, switch::SwitchState};
pub use nav::disclosure::DisclosureState;

pub use overlay::dialog::DialogState;
pub use overlay::popover::PopoverState;
pub use overlay::toast::{ToastOptions, ToastQueue};
