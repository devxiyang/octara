//! A cell divider with mouse dragging and keyboard resizing.

use crate::TuiTheme;
use octara::prelude::*;
use octara::tui::mix_oklab;
use std::time::Duration;

const DIVIDER_WIDTH: f32 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplitPaneOptions {
    pub min_primary: f32,
    pub min_secondary: f32,
    pub keyboard_step: f32,
}

impl Default for SplitPaneOptions {
    fn default() -> Self {
        Self { min_primary: 12.0, min_secondary: 8.0, keyboard_step: 2.0 }
    }
}

pub fn split_pane(primary: impl IntoView, secondary: impl IntoView, width: impl IntoProp<f32>) -> El {
    split_pane_with(primary, secondary, width, SplitPaneOptions::default())
}

pub fn split_pane_with(primary: impl IntoView, secondary: impl IntoView, width: impl IntoProp<f32>, options: SplitPaneOptions) -> El {
    let (primary, secondary, mut width) = (primary.into_view(), secondary.into_view(), width.into_prop());
    hstack().fill().min_height(0).child(scoped(move |build| {
        let desired = build.memo(move |read| match &mut width {
            Prop::Static(value) => *value,
            Prop::Dyn(get) => get(read),
        });
        let relative = build.signal(None::<f32>);
        let press = build.signal(None::<Duration>);
        let dragging = build.signal(None::<f32>);
        let bounds = build.signal(None::<LayoutBox>);
        let shown = build.memo(move |read| read.get(desired) > 0.0);
        let size = build.memo(move |read| {
            let width = read.get(relative).unwrap_or_else(|| read.get(desired));
            let available = read.get(bounds).map_or(f32::MAX, |bounds| (bounds.rect.w - DIVIDER_WIDTH).max(0.0));
            constrain(width, available, options)
        });
        let divider = text(move |read: &mut ReadCx<'_>| {
            let height = read.get(bounds).map_or(1.0, |bounds| bounds.rect.h);
            let rows = height.clamp(1.0, 2048.0) as usize;
            let mut line = "│\n".repeat(rows);
            line.pop();
            line
        })
        .width(1)
        .fill_height()
        .shrink(0.0)
        .selectable(false)
        .focusable()
        .cell_rule()
        .semantic_role(SemanticRole::Container)
        .cursor(CursorStyle::ResizeLeftRight)
        .label("Resize panes")
        .style_in_env(move |read, env, patch| {
            let theme = TuiTheme::read(read, env);
            let neutral = theme.canvas.with_alpha(1.0);
            let color = if read.with(dragging, Option::is_some) { theme.accent } else { mix_oklab(theme.separator, neutral, 0.55) };
            patch.display(if read.get(shown) { Display::Flex } else { Display::None }).foreground(color)
        })
        .hover(|patch| patch.foreground(ColorToken::Accent))
        .focus_within(|patch| patch.foreground(ColorToken::Accent))
        .on_tap(move |write| {
            let now = write.now();
            if write.get(press).is_some_and(|last| now.saturating_sub(last) <= Duration::from_millis(450)) {
                write.set(relative, None);
                write.set(press, None);
            } else {
                write.set(press, Some(now));
            }
        })
        .on_drag(move |write, event| {
            match event.phase {
                DragPhase::Start => {
                    let start = write.get(size);
                    write.set(dragging, Some(start));
                }
                DragPhase::Move => {}
                DragPhase::End | DragPhase::Cancel => {
                    write.set(dragging, None);
                    return;
                }
            }
            if let Some(start) = write.get(dragging) {
                let available = write.get(bounds).map_or(f32::MAX, |bounds| (bounds.rect.w - DIVIDER_WIDTH).max(0.0));
                write.set(relative, Some(constrain(start - event.displacement.x, available, options)));
            }
        })
        .on_key(move |write, event| {
            if !event.modifiers.is_empty() {
                return false;
            }
            let direction = match event.key {
                Key::Left => 1.0,
                Key::Right => -1.0,
                Key::Home => {
                    write.set(relative, None);
                    return true;
                }
                _ => return false,
            };
            let position = write.get(size);
            let available = write.get(bounds).map_or(f32::MAX, |bounds| (bounds.rect.w - DIVIDER_WIDTH).max(0.0));
            write.set(relative, Some(constrain(position + direction * options.keyboard_step, available, options)));
            true
        });
        hstack()
            .fill()
            .min_height(0)
            .observe_geometry(bounds)
            .child(vstack().grow(1.0).min_width(0).fill_height().child(primary))
            .child(
                spacer()
                    .width(1)
                    .shrink(0.0)
                    .selectable(false)
                    .style_with(move |read, patch| patch.display(if read.get(shown) { Display::Flex } else { Display::None })),
            )
            .child(divider)
            .child(
                vstack()
                    .fill_height()
                    .min_width(0)
                    .shrink(0.0)
                    .style_with(move |read, patch| {
                        patch.width(read.get(size)).display(if read.get(shown) { Display::Flex } else { Display::None })
                    })
                    .child(secondary),
            )
    }))
}

fn constrain(width: f32, available: f32, options: SplitPaneOptions) -> f32 {
    let max = (available - options.min_primary.max(0.0)).max(0.0);
    let min = options.min_secondary.max(0.0).min(max);
    if width.is_finite() { width.clamp(min, max) } else { min }
}
