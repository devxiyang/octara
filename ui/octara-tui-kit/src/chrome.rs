//! Terminal panels and quiet application chrome.

use crate::{BorderStyle, BorderTitle, TuiTheme};
use octara::prelude::*;

pub fn panel(border: BorderStyle, title: Option<BorderTitle>) -> El {
    let mut panel = vstack().cell_border(border).fill_width().style_in_env(|read, env, patch| {
        let theme = TuiTheme::read(read, env);
        patch.background(theme.surface).border_color(theme.separator).foreground(theme.primary)
    });
    match border {
        BorderStyle::None => {}
        BorderStyle::LeftBar => panel = panel.border_left(1).padding_start(1),
        _ => panel = panel.border(1),
    }
    if let Some(title) = title {
        panel = panel.border_title(title);
    }
    panel
}

pub fn split_pane(primary: impl IntoView, secondary: impl IntoView, width: impl IntoProp<f32>) -> El {
    let mut width = width.into_prop();
    hstack().fill().min_height(0).child(vstack().grow(1.0).min_width(0).fill_height().child(primary)).child(
        vstack()
            .fill_height()
            .shrink(0.0)
            .style_with(move |read, patch| {
                let width = match &mut width {
                    Prop::Static(width) => *width,
                    Prop::Dyn(width) => width(read),
                };
                patch.width(width.max(0.0)).display(if width > 0.0 { Display::Flex } else { Display::None })
            })
            .child(secondary),
    )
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
