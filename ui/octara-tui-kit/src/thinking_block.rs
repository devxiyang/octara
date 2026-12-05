use crate::TuiTheme;
use octara::prelude::*;
use std::{sync::Arc, time::Duration};

/// Caller-supplied summaries of completed or ongoing work.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThinkingSummary {
    pub elapsed: Duration,
    pub steps: Vec<String>,
}

/// A one-row disclosure that can expand to show a summary of the work.
pub fn thinking_block(build: &mut BuildCx<'_>, summary: ReadSignal<ThinkingSummary>) -> El {
    let expanded = build.signal(false);
    let title = build.memo(move |read| {
        read.with(summary, |summary| {
            let steps = summary.steps.len();
            let unit = if steps == 1 { "step" } else { "steps" };
            Arc::<str>::from(format!("Thought {:.1}s · {steps} {unit}", summary.elapsed.as_secs_f64()))
        })
    });
    let header = hstack()
        .fill_width()
        .min_width(0)
        .height(1)
        .shrink(0.0)
        .spacing(1)
        .selectable(false)
        .focusable()
        .semantic_role(SemanticRole::Button)
        .semantic_label(title)
        .expanded(expanded.read_only())
        .semantic_data(move |read| {
            let (elapsed, steps) = read.with(summary, |summary| (summary.elapsed.as_secs_f64(), summary.steps.len()));
            crate::semantic::object([("elapsed_seconds", elapsed.into()), ("steps", steps.into()), ("expanded", read.get(expanded).into())])
        })
        .style_in_env(|read, env, patch| {
            let theme = TuiTheme::read(read, env);
            patch.foreground(theme.muted).ring_color(theme.focus_ring)
        })
        .hover(|patch| patch.underline(true))
        .focus_visible(|patch| patch.ring(1))
        .on_tap(move |write| {
            let next = !write.get(expanded);
            write.set(expanded, next);
        })
        .child(text(move |read: &mut ReadCx<'_>| if read.get(expanded) { "▾" } else { "▸" }).width(1).shrink(0.0).decorative())
        .child(text(title).min_width(0).text_overflow(TextOverflow::Ellipsis).decorative());
    vstack().fill_width().min_width(0).child(header).child(show(
        move |read| read.get(expanded) && read.with(summary, |summary| !summary.steps.is_empty()),
        move |_| {
            text(move |read: &mut ReadCx<'_>| read.with(summary, |summary| summary.steps.join("\n")))
                .fill_width()
                .min_width(0)
                .padding_start(2)
                .italic(true)
                .style_in_env(|read, env, patch| patch.foreground(TuiTheme::read(read, env).muted))
        },
    ))
}
