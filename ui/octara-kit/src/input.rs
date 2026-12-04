//! Themed inputs, pickers, and form components.

pub mod checkbox;
pub mod choices;
mod editor;
pub mod forms;
pub mod range;
pub mod search_field;
pub mod secure_field;
pub mod switch;
pub mod text_area;
pub mod text_field;

use octara::prelude::El;

fn test_part<C>(element: El<C>, id: Option<&str>, part: &str) -> El<C> {
    match id {
        Some(id) if part.is_empty() => element.test_id(id.to_owned()),
        Some(id) => element.test_id(format!("{id}-{part}")),
        None => element,
    }
}
