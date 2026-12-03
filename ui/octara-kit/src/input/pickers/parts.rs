use super::PickerLocale;
use crate::headless::PopoverState;
use crate::{
    KitLocale,
    action::button::{ButtonVariant, Size},
    input::test_part,
    overlay::popover::PopupOptions,
    theme::parts::{button_part, popup_surface},
};
use octara::prelude::*;

#[derive(Default)]
pub(super) struct PickerParts {
    pub(super) id: Option<String>,
    pub(super) label: Option<String>,
    pub(super) popup: PopupOptions,
    pub(super) panel_style: StylePatch,
}

impl PickerParts {
    pub fn trigger(&self, caption: impl Fn(&mut ReadCx<'_>) -> String + Clone + 'static) -> El {
        let visible = caption.clone();
        let trigger = button_part(
            row().gap(sp(2.0)).child(text(move |r: &mut ReadCx<'_>| visible(r)).min_w(0).tabular_nums(true)),
            Size::Md,
            ButtonVariant::Secondary,
        )
        .a11y_value(move |r: &mut ReadCx<'_>| caption(r));
        let trigger = test_part(trigger.min_w(0), self.id.as_deref(), "");
        match &self.label {
            Some(label) => trigger.label(label.clone()),
            None => trigger,
        }
    }

    pub fn overlay(
        self,
        b: &mut BuildCx<'_>,
        popup: PopoverState,
        trigger: El,
        panel: fn() -> El,
        mut content: impl FnMut(&mut BuildCx<'_>, Option<&str>, El) -> El + 'static,
    ) -> El {
        let (trigger, trigger_width) = self.popup.anchor(b, trigger);
        popup.overlay(trigger, self.popup.placement, self.popup.anchor_target, move |b| {
            let panel = test_part(popup_surface(panel()), self.id.as_deref(), "popover").tabular_nums(true);
            let panel = content(b, self.id.as_deref(), panel);
            let panel = self.popup.surface(panel, trigger_width).style_patch(&self.panel_style);
            popup.panel(panel)
        })
    }
}

pub(super) fn picker_locale(b: &BuildCx<'_>) -> PickerLocale {
    b.context().unwrap_or_else(|| KitLocale::get(b).pickers)
}

macro_rules! picker_methods {
    () => {
        pub fn test_id(mut self, id: impl Into<String>) -> Self {
            self.parts.id = Some(id.into());
            self
        }

        pub fn label(mut self, label: impl Into<String>) -> Self {
            self.parts.label = Some(label.into());
            self
        }

        pub fn popup(mut self, popup: PopupOptions) -> Self {
            self.parts.popup = popup;
            self
        }

        /// Sets the motion of the popup surface.
        pub fn motion(self, motion: MotionToken) -> Self {
            self.style_panel(|style| style.motion(motion))
        }

        pub fn style_panel(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
            self.parts.panel_style = style(self.parts.panel_style);
            self
        }
    };
}

pub(super) use picker_methods;
