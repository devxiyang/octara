use super::{ACCENT, BORDER, PANEL, TEXT, action};
use octara::prelude::*;
use octara_icons as icons;
#[ui]
pub(super) fn panel(cx: &mut BuildCx<'_>) -> El {
    let details = cx.signal(false);
    let refreshed = cx.signal(false);

    col()
        .gap(8)
        .child(
            row()
                .gap(8)
                .child(action("gpu-transition-switch", "Switch content", icons::STACK).on_press(move |w| w.update(details, |v| *v = !*v)))
                .child(
                    action("gpu-transition-refresh", "Refresh color", icons::ARROW_COUNTER_CLOCKWISE)
                        .on_press(move |w| w.update(refreshed, |v| *v = !*v)),
                ),
        )
        .child(
            col().h(84).rounded(12.0).overflow_x(Overflow::Clip).overflow_y(Overflow::Clip).border(1).border_color(BORDER).bg(PANEL).child(
                col()
                    .test_id("gpu-transition-region")
                    .size(rel(1.0))
                    .p(8)
                    .paint_transition(TransitionEffect::Crossfade, move |r: &mut ReadCx<'_>| u64::from(r.get(details)), Curve::Fade(4.0))
                    .child(keyed(
                        move |r| r.get(details),
                        move |_, details| {
                            let details = *details;
                            let color = move |r: &mut ReadCx<'_>| match (details, r.get(refreshed)) {
                                (false, _) => rgb(0xcc4e59),
                                (true, false) => rgb(0x437cea),
                                (true, true) => rgb(0x29c690),
                            };
                            row().h(rel(1.0)).align(AlignItems::Center).child(el().w(if details { 76.0 } else { 0.0 }).shrink(0.0)).child(
                                el().test_id("gpu-transition-content")
                                    .role(Role::Button)
                                    .label(if details { "Pass details" } else { "Flow preview" })
                                    .focusable()
                                    .h(56)
                                    .w(166)
                                    .rounded(6.0)
                                    .align(AlignItems::Center)
                                    .justify(JustifyContent::Center)
                                    .bg(color)
                                    .text_color(TEXT)
                                    .border(1)
                                    .when(State::FOCUS_VISIBLE, |style| style.border_color(ACCENT))
                                    .on_press(move |w| w.update(refreshed, |v| *v = !*v))
                                    .child(text(if details { "Pass details" } else { "Flow preview" }).text_size(13)),
                            )
                        },
                    )),
            ),
        )
}
