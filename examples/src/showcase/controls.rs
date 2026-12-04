//! Numeric drafts, a slider, progress, and menu actions share application state.

use super::{menus::action, section};
use octara::prelude::*;
use octara_kit::Range;
use octara_kit::{FormRowInfo, MenuState, button, form_row, menu, progress, slider, text_field};

fn parse_number(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|value| value.is_finite())
}

#[ui]
pub fn view(cx: &mut BuildCx<'_>) -> El {
    let range = Range::new(0.0, 1.0, 0.05);
    let value = cx.signal(0.35);
    let draft = cx.signal("0.35".to_owned());
    let disabled = cx.signal(false);
    let unknown = cx.signal(false);
    let menu_open = cx.signal(false);
    let status = cx.signal("No value submitted yet.".to_owned());
    let error = cx.memo(move |r| {
        (!parse_number(&r.get(draft)).is_some_and(|value| (0.0..=1.0).contains(&value)))
            .then(|| "Enter a number between 0 and 1.".to_owned())
    });
    let info = cx.memo(move |r| FormRowInfo {
        description: "Range 0–1 in steps of 0.05. Press Enter or leave the field to submit.".into(),
        error: r.get(error),
        required: true,
    });
    let percent = cx.memo(move |r| (!r.get(unknown)).then(|| r.get(value) * 100.0));
    let publish = move |w: &mut WriteCx<'_>| {
        if let Some(next) = parse_number(&w.get(draft)).filter(|number| (0.0..=1.0).contains(number)) {
            w.set(value, next);
            w.set(status, format!("Submitted: {next}"));
        }
    };
    let commit = move |w: &mut WriteCx<'_>| {
        if w.get(error).is_none()
            && let Some(value) = parse_number(&w.get(draft))
        {
            w.set(draft, range.normalize_text(value));
            publish(w);
        }
    };
    let set_value = move |w: &mut WriteCx<'_>, next: f64| {
        w.set(value, next);
        w.set(draft, next.to_string());
        w.set(status, format!("Slider value: {next}"));
    };
    let slider_value = cx.binding(move |r| r.get(value), set_value);
    let number = text_field(draft.into()).width(fraction(1.0)).disabled(disabled).build().on_submit(publish).on_blur(publish);
    let actions = MenuState::new(cx, menu_open, move |r| Menu {
        name: "Value actions".into(),
        items: vec![
            action("controls.reset", "Reset", None),
            action("controls.toggle_disabled", "Disable editing", Some(r.get(disabled))),
            MenuItem::Separator,
            action("controls.minimum", "Set to minimum", None),
            action("controls.maximum", "Set to maximum", None),
        ],
    });
    section("Numbers, progress and menus")
        .width(fraction(1.0))
        .on_command("controls.reset", move |w| set_value(w, 0.35))
        .on_command("controls.toggle_disabled", move |w| w.update(disabled, |value| *value = !*value))
        .on_command("controls.minimum", move |w| set_value(w, 0.0))
        .on_command("controls.maximum", move |w| set_value(w, 1.0))
        .child(form_row("Intensity").test_id("controls-number").control(number).info(info))
        .child(
            slider(slider_value)
                .range(0.0, 1.0)
                .step(0.05)
                .test_id("controls-slider")
                .label("Intensity slider")
                .width(fraction(1.0))
                .disabled(disabled),
        )
        .child(progress(percent).max(100.0).test_id("controls-progress").label("Sample progress").width(fraction(1.0)))
        .child(
            hstack()
                .wrap(FlexWrap::Wrap)
                .spacing(spacing_steps(2.0))
                .child(
                    button("Submit value")
                        .test_id("controls-commit")
                        .disabled(move |r: &mut ReadCx<'_>| r.get(disabled) || r.get(error).is_some())
                        .on_tap(commit),
                )
                .child(
                    button("Toggle indeterminate progress")
                        .test_id("controls-progress-mode")
                        .on_tap(move |w| w.update(unknown, |value| *value = !*value)),
                )
                .child(menu(actions).test_id("controls-menu").trigger(button("Actions").build()).build(cx)),
        )
        .child(text(status).test_id("controls-status").role(Role::Status).live(Live::Polite).font(Font::Subheadline))
}
