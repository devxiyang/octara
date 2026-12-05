//! Terminal panels and quiet application chrome.

use crate::{BorderStyle, BorderTitle, TuiTheme};
use octara::prelude::*;

pub(crate) fn optical_padding() -> Edges<Option<Length>> {
    [Some(1.0.into()), Some(2.0.into()), Some(1.0.into()), Some(2.0.into())].into()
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
