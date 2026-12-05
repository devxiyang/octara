//! Terminal panels and quiet application chrome.

use crate::{BorderStyle, BorderTitle, TuiTheme};
use octara::prelude::*;

pub(crate) fn optical_padding() -> Edges<Option<Length>> {
    [Some(1.0.into()), Some(2.0.into()), Some(1.0.into()), Some(2.0.into())].into()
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
    let mut panel = vstack().cell_border(border).fill_width().padding(optical_padding()).style_in_env(|read, env, patch| {
        let theme = TuiTheme::read(read, env);
        patch.background(theme.surface).border_color(theme.separator).foreground(theme.primary)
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
    let mut bar = hstack().fill_width().height(1).shrink(0.0).padding(Edges::horizontal(Length::Px(1.0))).spacing(2).selectable(false);
    for &(key, action) in bindings {
        bar = bar.child(
            hstack()
                .spacing(1)
                .child(text(key.to_owned()).style_in_env(|read, env, patch| patch.foreground(TuiTheme::read(read, env).secondary)))
                .child(text(action.to_owned()).style_in_env(|read, env, patch| patch.foreground(TuiTheme::read(read, env).muted))),
        );
    }
    bar
}
