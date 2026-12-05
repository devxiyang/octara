//! A header that reveals in-flow content.

use crate::headless::{DisclosureState, core::control::Control};
use crate::{
    action::button::{ButtonVariant, ControlSize},
    theme::{
        builder::{Root, impl_styled},
        feedback::emit_haptic,
        parts::button_part,
    },
};
use octara::prelude::*;

type Content = dyn FnMut(&mut BuildCx<'_>) -> View;

/// A controlled or local disclosure with a lazily mounted panel.
#[must_use]
pub struct Disclosure {
    root: Root,
    open: Control<bool>,
    id: Option<String>,
    header: Option<View>,
    content: Option<Box<Content>>,
    trigger_style: StylePatch,
    panel_style: StylePatch,
    haptic: Option<HapticToken>,
}

/// Creates a disclosure bound to a value, signal, or binding.
pub fn disclosure(open: impl Into<Control<bool>>) -> Disclosure {
    Disclosure {
        root: Root::default(),
        open: open.into(),
        id: None,
        header: None,
        content: None,
        trigger_style: StylePatch::default(),
        panel_style: StylePatch::default(),
        haptic: None,
    }
}

impl_styled!(Disclosure);

impl Disclosure {
    /// Names the root and its `{id}-trigger` and `{id}-content` test targets.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn header(mut self, header: impl IntoView) -> Self {
        self.header = Some(header.into_view());
        self
    }

    /// Builds the panel in its own scope on each opening.
    pub fn content<V: IntoView>(mut self, mut content: impl FnMut(&mut BuildCx<'_>) -> V + 'static) -> Self {
        self.content = Some(Box::new(move |build| content(build).into_view()));
        self
    }

    /// Emits optional tactile feedback when the header is activated.
    pub fn haptic(mut self, token: HapticToken) -> Self {
        self.haptic = Some(token);
        self
    }

    pub fn style_trigger(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.trigger_style = style(self.trigger_style);
        self
    }

    pub fn style_panel(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.panel_style = style(self.panel_style);
        self
    }

    pub fn build(self, build: &mut BuildCx<'_>) -> El {
        let disclosure = DisclosureState::new(build, self.open);
        let mut trigger = button_part(
            hstack()
                .align(octara::Align::Center)
                .spacing(spacing_steps(1.5))
                .child(
                    icon(crate::icons::CARET_RIGHT.into())
                        .size(spacing_steps(3.5))
                        .fixed()
                        .decorative()
                        .animation(Animation::snappy_with(0.20, 0.0))
                        .style_with(move |read, style| style.rotation(if disclosure.is_open(read) { 90.0 } else { 0.0 })),
                )
                .child(self.header),
            ControlSize::Small,
            ButtonVariant::Ghost,
        )
        .style_patch(&self.trigger_style);
        let mut root = vstack().semantic_role(SemanticRole::Container).layout_animation(Animation::smooth());
        if let Some(id) = &self.id {
            trigger = trigger.test_id(format!("{id}-trigger"));
            root = root.test_id(id.clone());
        }
        if let Some(token) = self.haptic {
            trigger = trigger.on_tap(move |write| emit_haptic(write, token));
        }
        root = root.child(disclosure.button(trigger));
        if let Some(mut content) = self.content {
            let content_id = self.id.map(|id| format!("{id}-content"));
            let panel_style = self.panel_style;
            root = root.child(disclosure.panel(move |build| {
                let mut panel = vstack().style_patch(&panel_style).child(content(build));
                if let Some(id) = &content_id {
                    panel = panel.test_id(id.clone());
                }
                panel
            }));
        }
        self.root.apply(root)
    }
}

impl IntoView for Disclosure {
    fn into_view(self) -> View {
        scoped(move |build| self.build(build))
    }
}
