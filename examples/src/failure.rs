//! Fault injection for the native runtime failure boundary.

use octara::prelude::*;
use octara_kit::button;

#[ui]
pub fn view(cx: &mut BuildCx<'_>) -> El {
    let count = cx.signal(0_u32);
    let fail_binding = cx.signal(false);
    vstack()
        .size(fraction(1.0))
        .padding(spacing_steps(4.0))
        .spacing(spacing_steps(3.0))
        .child(text("Runtime failure validation"))
        .child(
            text(move |r: &mut ReadCx<'_>| {
                assert!(!r.get(fail_binding), "injected binding panic");
                format!("Accepted: {}", r.get(count))
            })
            .test_id("status"),
        )
        .child(button("Accept").test_id("accept").on_tap(move |w| w.update(count, |n| *n += 1)))
        .child(button("Panic in handler").test_id("fail_event").on_tap(|_| panic!("injected event panic")))
        .child(button("Panic in task").test_id("fail_task").on_tap(|w| {
            w.spawn("inject fault", |_| async { panic!("injected task panic") });
        }))
        .child(button("Panic in binding").test_id("fail_binding").on_tap(move |w| w.set(fail_binding, true)))
}
