//! The active indicator is a child of the selected control's settled box.

use octara::prelude::*;

pub(super) fn selection_indicator<K: PartialEq + 'static>(
    item: El,
    selected: Binding<Option<K>>,
    key: K,
    scope: ScopeId,
    id: Option<String>,
    mut indicator: impl FnMut() -> El + 'static,
) -> El {
    item.relative().child(show(
        move |read| read.with(selected, |value| value.as_ref() == Some(&key)),
        move |_| {
            let indicator =
                indicator().absolute().inset(0).z_index(-1).a11y_hidden().pointer_events_none().matched_geometry("selection", scope);
            if let Some(id) = &id { indicator.test_id(format!("{id}-indicator")) } else { indicator }
        },
    ))
}
