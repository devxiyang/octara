//! Model selection and the conversation settings dialog.

use super::FULL;
use crate::{chat::Chat, settings::Generation};
use octara::prelude::*;
use octara_kit::{Choice, DialogState, SelectSearch, close_button, headless::SelectionModel};
use octara_kit::{button, dialog, select, text_field};

#[ui]
pub(super) fn model_picker(chat: Chat, compact: ReadSignal<bool>, choices: ReadList<String, Choice>, no_models: bool) -> View {
    scoped(move |b| {
        let model = SelectSearch::new(b, choices, SelectionModel::Single(chat.model.into()));
        select(model).test_id("model").label("Model").options(choices).trigger(move |caption| {
            let caption = move |r: &mut ReadCx<'_>| if no_models { "No models".into() } else { r.get(caption) };
            button(caption)
                .build()
                .style_with(move |r, p| p.width(if r.get(compact) { 124.0 } else { 206.0 }))
                .min_width(0)
                .line_limit(1)
                .overflow_x(Overflow::Hidden)
                .disabled(no_models)
                .tooltip("Applies to the next message or regenerated answer.")
        })
    })
}

pub(super) fn settings_dialog(chat: Chat, open: Signal<bool>, choices: ReadList<String, Choice>) -> View {
    dialog(DialogState::controlled(open.into()))
        .test_id("settings")
        .title("Conversation settings")
        .description("Choose how your next answer is generated.")
        .dismiss_on_outside_press(false)
        .content(move |b| {
            let close = b.close_handle().expect("settings dialog close handle");
            let initial = b.sample(chat.generation);
            let selection = b.sample(chat.model);
            let model = b.signal(selection);
            let model_picker = SelectSearch::new(b, choices, SelectionModel::Single(model.into()));
            let temperature = b.signal(initial.temperature.map_or_else(String::new, |n| n.to_string()));
            let tokens = b.signal(initial.max_completion_tokens.map_or_else(String::new, |n| n.to_string()));
            let error = b.signal(String::new());
            let default_model = b.read(|r| r.row(choices, 0));
            let valid = b.memo(move |r| {
                r.get(model).is_some_and(|id| r.with_row(choices, &id, |choice| choice.is_some()))
                    && r.with2(temperature, tokens, |t, n| Generation::parse(t, n).is_ok())
            });
            vstack()
                .spacing(spacing_steps(3.0))
                .child(text("Model").font_weight(500))
                .child(
                    select(model_picker)
                        .test_id("settings-model")
                        .label("Model")
                        .options(choices)
                        .trigger(|caption| button(caption).fill_width().min_width(0).line_limit(1).build()),
                )
                .child(text("Temperature (0–2)").font_weight(500))
                .child(
                    text_field(temperature.into())
                        .build()
                        .test_id("settings-temperature")
                        .label("Temperature")
                        .invalid(move |r: &mut ReadCx<'_>| r.with(temperature, |t| Generation::parse(t, "").is_err()))
                        .width(FULL),
                )
                .child(text("Maximum output tokens (1–131072)").font_weight(500))
                .child(
                    text_field(tokens.into())
                        .build()
                        .test_id("settings-tokens")
                        .label("Maximum output tokens")
                        .invalid(move |r: &mut ReadCx<'_>| r.with(tokens, |n| Generation::parse("", n).is_err()))
                        .width(FULL),
                )
                .child(
                    text("Leave either field blank to use the model’s default.")
                        .font(Font::Subheadline)
                        .foreground(ColorToken::LabelSecondary),
                )
                .child(
                    text(move |r: &mut ReadCx<'_>| {
                        r.with2(temperature, tokens, |t, n| Generation::parse(t, n))
                            .err()
                            .unwrap_or_else(|| if r.get(valid) { r.get(error) } else { "Choose an available model.".into() })
                    })
                    .test_id("settings-error")
                    .role(Role::Status)
                    .live(Live::Polite)
                    .font(Font::Subheadline)
                    .foreground(ColorToken::Danger),
                )
                .child(
                    hstack()
                        .spacing(spacing_steps(2.0))
                        .wrap(FlexWrap::Wrap)
                        .child(button("Restore defaults").ghost().build().test_id("settings-reset").on_tap(move |w| {
                            w.set(model, default_model.clone());
                            w.set(temperature, String::new());
                            w.set(tokens, String::new());
                            w.set(error, String::new());
                        }))
                        .child(spacer().grow(1.0))
                        .child(close_button(button("Cancel").build().test_id("settings-cancel")))
                        .child(
                            button("Save")
                                .primary()
                                .build()
                                .test_id("settings-save")
                                .disabled(move |r: &mut ReadCx<'_>| !r.get(valid))
                                .on_tap(move |w| {
                                    let selected = w.get(model);
                                    let t = w.get(temperature);
                                    let n = w.get(tokens);
                                    match Generation::parse(&t, &n).and_then(|generation| chat.configure(w, selected, generation)) {
                                        Ok(()) => close.close(w),
                                        Err(message) => w.set(error, message),
                                    }
                                }),
                        ),
                )
        })
        .into_view()
}
