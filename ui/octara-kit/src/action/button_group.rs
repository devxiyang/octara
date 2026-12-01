//! Labeled groups of related actions.

use octara::prelude::*;
use std::sync::Arc;

/// A set of related actions presented as an accessible group.
#[must_use]
pub struct ButtonGroup {
    element: El,
}

/// Creates a horizontal action group. Add controls with `.child(...)`.
#[ui]
#[track_caller]
pub fn button_group() -> ButtonGroup {
    ButtonGroup { element: row().items_center().gap_1().role(Role::Group).orientation(Orientation::Horizontal) }
}

impl ButtonGroup {
    pub fn child(mut self, action: impl IntoView) -> Self {
        self.element = self.element.child(action);
        self
    }

    pub fn vertical(mut self) -> Self {
        self.element = self.element.direction(FlexDirection::Column).items_stretch().orientation(Orientation::Vertical);
        self
    }

    pub fn test_id(mut self, id: impl IntoProp<Arc<str>>) -> Self {
        self.element = self.element.test_id(id);
        self
    }

    pub fn label(mut self, label: impl IntoProp<Arc<str>>) -> Self {
        self.element = self.element.label(label);
        self
    }

    pub fn build(self) -> El {
        self.element
    }
}

impl Styled for ButtonGroup {
    fn push_styles(mut self, properties: &[StyleProp]) -> Self {
        self.element = self.element.push_styles(properties);
        self
    }
}

impl IntoView for ButtonGroup {
    fn into_view(self) -> View {
        self.build().into_view()
    }

    fn with_component(mut self, component: Component) -> Self {
        self.element = self.element.with_component(component);
        self
    }
}
