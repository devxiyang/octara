//! Declarative forms, validation feedback, and submit controls.

mod frame;
mod submit;
mod validated_field;

pub use frame::{Form, form};
pub use octara_headless::input::form::{FieldError, Form as FormDefinition, FormField, FormState};
pub use submit::{FormSubmit, form_submit};
pub use validated_field::{ValidatedField, form_field};
