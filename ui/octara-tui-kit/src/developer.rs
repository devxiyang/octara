//! Compact cards for developer activity.

use crate::{BorderStyle, TuiIcon, TuiTheme, panel};
use octara::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolStatus {
    Running,
    Succeeded,
    Failed,
}

impl ToolStatus {
    fn icon(self) -> TuiIcon {
        match self {
            Self::Running => TuiIcon::Active,
            Self::Succeeded => TuiIcon::Check,
            Self::Failed => TuiIcon::Warning,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Succeeded => "Succeeded",
            Self::Failed => "Failed",
        }
    }

    fn color(self, theme: TuiTheme) -> Color {
        match self {
            Self::Running => theme.info,
            Self::Succeeded => theme.success,
            Self::Failed => theme.danger,
        }
    }
}

pub fn tool_card(
    build: &mut BuildCx<'_>,
    title: impl IntoText,
    status: ToolStatus,
    output: impl FnMut(&mut BuildCx<'_>) -> El + 'static,
) -> El {
    let open = build.signal(false);
    let header = hstack()
        .height(1)
        .spacing(1)
        .fill_width()
        .selectable(false)
        .semantic_role(SemanticRole::Button)
        .focusable()
        .expanded(move |read: &mut ReadCx<'_>| read.get(open))
        .on_tap(move |write| {
            let next = !write.get(open);
            write.set(open, next);
        })
        .focus_visible(|patch| patch.ring(1).ring_color(ColorToken::Focus))
        .child(text(move |read: &mut ReadCx<'_>| if read.get(open) { "▾" } else { "▸" }).width(1))
        .child(text(title).grow(1.0))
        .child(status.icon().view(build))
        .child(text(status.label()).style_in_env(move |read, env, patch| patch.foreground(status.color(TuiTheme::read(read, env)))));
    panel(BorderStyle::LeftBar, None).padding_end(1).child(header).child(show(move |read| read.get(open), output))
}
