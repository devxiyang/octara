//! Native-window qualification of geometry feedback.

use octara::prelude::*;
use octara_examples::window_options;
use octara_kit::button;

#[ui]
fn layout_feedback(cx: &mut BuildCx<'_>) -> El {
    let wide = cx.signal(false);
    let geometry = cx.signal(None::<LayoutBox>);
    vstack()
        .size(fraction(1.0))
        .padding(spacing_steps(6.0))
        .spacing(spacing_steps(4.0))
        .child(text("Layout geometry feedback").font(Font::Title2).font_weight(600))
        .child(button("Change width").test_id("feedback-change").on_tap(move |w| w.update(wide, |value| *value = !*value)))
        .child(
            text(move |r: &mut ReadCx<'_>| format!("{:.0} pt wide", r.get(geometry).unwrap_or_default().rect.w)).test_id("feedback-status"),
        )
        .child(
            hstack()
                .test_id("feedback-box")
                .height(80)
                .background(ColorToken::Accent)
                .observe_geometry(geometry)
                .style_with(move |r, p| p.width(if r.get(wide) { 80 } else { 40 })),
        )
}

fn main() -> Result<(), octara_host_native::ShellError> {
    octara_examples_desktop::native::run(window_options("Octara layout feedback", 800.0, 500.0), layout_feedback)
}
