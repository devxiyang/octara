//! Two resizable panes with an accessible divider and collapse controls.

use crate::{
    KitLocale,
    action::button::{ButtonVariant, Size},
    theme::{
        builder::{Root, impl_styled},
        parts::button_part,
    },
};
use octara::prelude::*;
use octara_headless::{Pane, SplitPaneState};
use octara_icons as icons;

/// A resizable pair of panes controlled by a headless split state.
#[must_use]
pub struct SplitPane {
    root: Root,
    state: SplitPaneState,
    id: Option<String>,
    primary: Option<View>,
    secondary: Option<View>,
    primary_style: StylePatch,
    secondary_style: StylePatch,
    divider_style: StylePatch,
}

/// Creates a split pane with caller-supplied primary and secondary content.
pub fn split_pane(state: SplitPaneState) -> SplitPane {
    SplitPane {
        root: Root::default(),
        state,
        id: None,
        primary: None,
        secondary: None,
        primary_style: StylePatch::default(),
        secondary_style: StylePatch::default(),
        divider_style: StylePatch::default(),
    }
}

impl_styled!(SplitPane);

impl SplitPane {
    /// Names the root and its divider and collapse controls for testing.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn primary(mut self, primary: impl IntoView) -> Self {
        self.primary = Some(primary.into_view());
        self
    }

    pub fn secondary(mut self, secondary: impl IntoView) -> Self {
        self.secondary = Some(secondary.into_view());
        self
    }

    pub fn style_primary(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.primary_style = style(self.primary_style);
        self
    }

    pub fn style_secondary(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.secondary_style = style(self.secondary_style);
        self
    }

    pub fn style_divider(mut self, style: impl FnOnce(StylePatch) -> StylePatch) -> Self {
        self.divider_style = style(self.divider_style);
        self
    }

    pub fn build(self, build: &mut BuildCx<'_>) -> El {
        let state = self.state;
        let horizontal = state.axis() == Orientation::Horizontal;
        let locale = KitLocale::get(build);
        let directions = if horizontal { (icons::CARET_LEFT, icons::CARET_RIGHT) } else { (icons::CARET_UP, icons::CARET_DOWN) };
        let control = |pane, part, (close, open), (toward_primary, toward_secondary): (icons::PhosphorIcon, icons::PhosphorIcon)| {
            let glyph = keyed(
                move |read| state.is_collapsed(read, pane),
                move |_, collapsed| {
                    let reversed = *collapsed == (pane == Pane::Primary);
                    let glyph = if reversed { toward_secondary } else { toward_primary };
                    icon(glyph.into()).size(sp(3.5)).a11y_hidden()
                },
            );
            let button = button_part(el().child(glyph), Size::Sm, ButtonVariant::Ghost)
                .label(bind(move |read| if state.is_collapsed(read, pane) { open } else { close }));
            state.collapse_button(test_part(button, self.id.as_deref(), part), pane)
        };
        let line = el().bg(ColorToken::Border).a11y_hidden();
        let line = if horizontal { line.w(1.0).h_full() } else { line.w_full().h(1.0) };
        let handle = state.divider(test_part(
            el().label(locale.resize)
                .grow(1.0)
                .min_w_0()
                .min_h_0()
                .align(AlignItems::Center)
                .justify(JustifyContent::Center)
                .cursor(if horizontal { CursorStyle::ResizeLeftRight } else { CursorStyle::ResizeUpDown })
                .border(1.0)
                .border_color(Color::TRANSPARENT)
                .focus_visible(|style| style.border_color(ColorToken::Focus))
                .style_patch(&self.divider_style)
                .child(line),
            self.id.as_deref(),
            "divider",
        ));
        let controls = if horizontal { col() } else { row() }
            .shrink_0()
            .child(control(Pane::Primary, "primary-toggle", (locale.collapse_primary, locale.expand_primary), directions))
            .child(handle)
            .child(control(Pane::Secondary, "secondary-toggle", (locale.collapse_secondary, locale.expand_secondary), directions));
        let primary = el().min_w_0().min_h_0().shrink_0().style_with(move |read, style| {
            if state.is_collapsed(read, Pane::Secondary) {
                return style.grow(1.0).basis(0.0);
            }
            let size = state.primary_size(read);
            if horizontal { style.w(size) } else { style.h(size) }
        });
        let secondary = el().grow(1.0).basis(0.0).min_w_0().min_h_0();
        let root = (if horizontal { row() } else { col() })
            .min_w_0()
            .min_h_0()
            .align(AlignItems::Stretch)
            .child(state.pane(primary.style_patch(&self.primary_style).child(self.primary), Pane::Primary))
            .child(controls)
            .child(state.pane(secondary.style_patch(&self.secondary_style).child(self.secondary), Pane::Secondary));
        let root = match self.id {
            Some(id) => root.test_id(id),
            None => root,
        };
        self.root.apply(state.root(root))
    }
}

impl IntoView for SplitPane {
    fn into_view(self) -> View {
        scoped(move |build| self.build(build))
    }
}

fn test_part(el: El, id: Option<&str>, part: &str) -> El {
    match id {
        Some(id) => el.test_id(format!("{id}-{part}")),
        None => el,
    }
}
