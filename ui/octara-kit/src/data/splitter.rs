//! A standalone horizontal resize handle for independently arranged panes.

use crate::{
    KitLocale, TOUCH_TARGET,
    theme::builder::{Root, impl_styled},
};
use octara::prelude::*;
use octara_headless::data::splitter::SplitterState;

/// A horizontal resize handle driven by the application's width binding.
#[must_use]
pub struct Splitter {
    root: Root,
    width: Binding<f32>,
}

/// Creates a horizontal handle. The width binding owns bounds and may normalize or reject changes.
pub fn splitter(width: Binding<f32>) -> Splitter {
    Splitter { root: Root::default(), width }
}

impl_styled!(Splitter);

impl Splitter {
    pub fn test_id(mut self, value: impl IntoProp<std::sync::Arc<str>>) -> Self {
        let value = value.into_prop();
        self.root = self.root.configure(move |element| element.test_id(value));
        self
    }

    pub fn build(self, build: &mut BuildCx<'_>) -> El {
        let handle = el()
            .label(KitLocale::get(build).resize)
            .w(sp(1.75))
            .when(When::Touch, |style| style.min_w(TOUCH_TARGET).min_h(TOUCH_TARGET))
            .h_full()
            .shrink_0()
            .justify(JustifyContent::Center)
            .cursor(CursorStyle::ResizeLeftRight)
            .focus_visible(|style| style.bg(ColorToken::Focus.alpha(0.3)))
            .child(el().w(1.0).h_full().bg(ColorToken::Border).a11y_hidden());
        self.root.apply(SplitterState::new(build, self.width).handle(handle))
    }
}

impl IntoView for Splitter {
    fn into_view(self) -> View {
        scoped(move |build| self.build(build))
    }
}
