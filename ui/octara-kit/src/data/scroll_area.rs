//! A bounded scroll container for ordinary or virtual content.

use crate::theme::builder::{Root, impl_styled};
use octara::prelude::*;

/// A themed scrollport whose content mounts directly on the scrolling element.
#[must_use]
pub struct ScrollArea {
    root: Root,
    children: Vec<View>,
    axes: ScrollAxes,
}

/// Creates a vertical scrollport. Give it a bounded size through layout.
pub fn scroll_area() -> ScrollArea {
    ScrollArea { root: Root::default(), children: Vec::new(), axes: ScrollAxes::Y }
}

impl_styled!(ScrollArea);

impl ScrollArea {
    pub fn child(mut self, content: impl IntoView) -> Self {
        self.children.push(content.into_view());
        self
    }

    pub fn axes(mut self, axes: ScrollAxes) -> Self {
        self.axes = axes;
        self
    }

    pub fn observe_scroll(mut self, offset: Signal<Vec2>) -> Self {
        self.root = self.root.configure(move |element| element.observe_scroll(offset));
        self
    }

    pub fn configure(mut self, configure: impl FnOnce(El) -> El + 'static) -> Self {
        self.root = self.root.configure(configure);
        self
    }

    pub fn build(self, _: &mut BuildCx<'_>) -> El {
        self.element()
    }

    fn element(self) -> El {
        let area = vstack().semantic_role(SemanticRole::Region).min_width(0).min_height(0);
        let area = if self.axes.allows_y() { area.scroll(octara::Axis::Vertical) } else { area };
        let area = if self.axes.allows_x() { area.scroll(octara::Axis::Horizontal) } else { area };
        self.root.apply(area.children(self.children))
    }
}

impl IntoView for ScrollArea {
    fn into_view(self) -> View {
        self.element().into_view()
    }
}
