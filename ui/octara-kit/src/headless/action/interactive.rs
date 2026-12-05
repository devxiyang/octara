use octara::prelude::*;

/// Configures button semantics, focus and pointer states on the supplied element.
pub fn button<C>(element: El<C>) -> El<C> {
    data_interactive(element).semantic_role(SemanticRole::Button).focusable()
}

/// Opts the supplied element into hover, focus and press feedback.
pub fn data_interactive<C>(element: El<C>) -> El<C> {
    element.track_interaction()
}
