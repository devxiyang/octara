//! Nested scrolling for testing a native trackpad's direct and momentum phases.

use octara::prelude::*;
use octara_examples::window_options;
use octara_kit::button;

fn view(cx: &mut BuildCx<'_>) -> El {
    let revision = cx.signal(0_u32);
    let visible = cx.signal(true);
    vstack()
        .size(fraction(1.0))
        .spacing(spacing_steps(3.0))
        .padding(spacing_steps(4.0))
        .on_command("trackpad.remove", move |w| w.set(visible, false))
        .child(text("Nested trackpad scrolling").semantic_role(SemanticRole::Heading).font(Font::Title2))
        .child(button("Reset").test_id("trackpad-reset").on_tap(move |w| {
            w.set(visible, true);
            w.update(revision, |value| *value += 1);
        }))
        .child(keyed(
            move |r| r.get(revision),
            move |_, _| {
                vstack()
                    .test_id("trackpad-outer")
                    .min_height(0)
                    .grow(1.0)
                    .overflow_y(Overflow::Scroll)
                    .spacing(spacing_steps(2.0))
                    .child(text("Scroll here to move the outer viewport").height(64).shrink(0.0))
                    .child(show(
                        move |r| r.get(visible),
                        |_| {
                            vstack()
                                .test_id("trackpad-inner")
                                .label("Inner viewport")
                                .height(180)
                                .shrink(0.0)
                                .overflow_y(Overflow::Scroll)
                                .children(
                                    (1..=30).map(|n| text(format!("Inner row {n}")).height(27).shrink(0.0).padding(spacing_steps(1.0))),
                                )
                        },
                    ))
                    .children((1..=30).map(|n| text(format!("Outer row {n}")).height(31).shrink(0.0).padding(spacing_steps(1.0))))
            },
        ))
}

fn main() -> Result<(), octara_host_native::ShellError> {
    octara_examples_desktop::native::run(window_options("Octara Trackpad Validation", 480.0, 500.0), view)
}
