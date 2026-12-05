//! Terminal panels and quiet application chrome.

use crate::{BorderStyle, BorderTitle, TuiTheme};
use octara::prelude::*;
use octara::tui::TuiCapabilitiesKey;

pub(crate) fn horizontal_padding(read: &mut ReadCx<'_>) -> Length {
    let narrow = read.env_key::<TuiCapabilitiesKey>().is_some_and(|caps| read.get(caps).columns < 60);
    Length::Px(if narrow { 1.0 } else { 2.0 })
}

pub(crate) fn header_rule(build: &mut BuildCx<'_>) -> El {
    let geometry = build.signal(None::<LayoutBox>);
    let width = build.memo(move |read| read.get(geometry).map_or(0, |layout| layout.rect.w.clamp(0.0, 4096.0) as usize));
    text(move |read: &mut ReadCx<'_>| "▔".repeat(read.get(width)))
        .observe_geometry(geometry)
        .height(1)
        .fill_width()
        .min_width(0)
        .shrink(0.0)
        .text_wrap(TextWrap::None)
        .selectable(false)
        .pointer_events_none()
        .decorative()
        .style_in_env(|read, env, patch| patch.foreground(TuiTheme::read(read, env).separator))
}

pub fn panel(border: BorderStyle, title: Option<BorderTitle>) -> El {
    let mut panel = vstack().cell_border(border).fill_width().style_in_env(|read, env, patch| {
        let theme = TuiTheme::read(read, env);
        let horizontal = Some(horizontal_padding(read));
        let vertical = Some(Length::Px(1.0));
        patch
            .padding(Edges::from([vertical, horizontal, vertical, horizontal]))
            .background(theme.surface)
            .border_color(theme.separator)
            .foreground(theme.primary)
    });
    match border {
        BorderStyle::None => {}
        BorderStyle::LeftBar => panel = panel.border_left(1),
        _ => panel = panel.border(1),
    }
    if let Some(title) = title {
        panel = panel.border_title(title);
    }
    panel
}

pub fn status_bar(content: impl IntoView) -> El {
    hstack()
        .fill_width()
        .height(1)
        .shrink(0.0)
        .padding(Edges::horizontal(Length::Px(1.0)))
        .spacing(2)
        .selectable(false)
        .style_in_env(|read, env, patch| {
            let theme = TuiTheme::read(read, env);
            patch.background(theme.surface).foreground(theme.secondary)
        })
        .child(content)
}

pub fn keybind_bar(bindings: &[(&str, &str)]) -> El {
    keybind_strip().height(1).children(bindings.iter().map(|&(key, label)| keybind_label(key, label)))
}

/// A keyboard hint paired with the name of a mounted Octara command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeybindAction<'a> {
    pub key: &'a str,
    pub label: &'a str,
    pub command: &'a str,
}

impl<'a> KeybindAction<'a> {
    pub const fn new(key: &'a str, label: &'a str, command: &'a str) -> Self {
        Self { key, label, command }
    }
}

/// Shows tappable shortcuts. Activate an entry to request its mounted command.
pub fn keybind_bar_actions(bindings: &[KeybindAction<'_>]) -> El {
    keybind_strip().min_height(1).wrap(octara::FlexWrap::Wrap).children(bindings.iter().map(|binding| {
        let command = binding.command.to_owned();
        keybind_label(binding.key, binding.label)
            .height(1)
            .shrink(0.0)
            .focusable()
            .preserve_focus_on_press()
            .cursor(CursorStyle::PointingHand)
            .semantic_role(SemanticRole::Button)
            .semantic_label(binding.label.to_owned())
            .hover(|patch| patch.underline(true))
            .focus_visible(|patch| patch.underline(true))
            .on_tap(move |write| write.request_command(&command))
    }))
}

fn keybind_strip() -> El {
    hstack().fill_width().shrink(0.0).padding(Edges::horizontal(Length::Px(1.0))).spacing(2).selectable(false)
}

fn keybind_label(key: &str, label: &str) -> El {
    hstack()
        .spacing(1)
        .child(text(key.to_owned()).style_in_env(|read, env, patch| patch.foreground(TuiTheme::read(read, env).secondary)))
        .child(text(label.to_owned()).style_in_env(|read, env, patch| patch.foreground(TuiTheme::read(read, env).muted)))
}
