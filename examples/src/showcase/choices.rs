//! Searchable choices, a controlled popover, and a picker inside a dialog.

use super::section;
use octara::prelude::*;
use octara_kit::{Choice, SelectSearch, headless::SelectionModel};
use octara_kit::{PopoverState, button, popover, select, text_field};

fn cities(updated: bool) -> Vec<(String, Choice)> {
    let mut options: Vec<_> = [
        ("beijing", Choice::new("Beijing")),
        ("shanghai", Choice::new("Shanghai (unavailable)").disabled(true)),
        ("hangzhou", Choice::new(if updated { "Hangzhou (updated)" } else { "Hangzhou" })),
        ("shenzhen", Choice::new("Shenzhen")),
        ("guangzhou", Choice::new("Guangzhou")),
        ("chengdu", Choice::new("Chengdu")),
    ]
    .into_iter()
    .filter(|(key, _)| !updated || *key != "beijing")
    .map(|(key, choice)| (key.to_owned(), choice))
    .collect();
    options.extend((1..=24).map(|n| (format!("city-{n}"), Choice::new(format!("Sample city {n:02}")))));
    if updated {
        options.reverse();
    }
    options
}

#[ui]
pub fn view(cx: &mut BuildCx<'_>) -> El {
    let selected = cx.signal(Some("hangzhou".to_owned()));
    let updated = cx.signal(false);
    let options = cx.derive_list(move |r| cities(r.get(updated)));
    let visible = cx.signal(true);
    let details = cx.signal(false);
    let dialog = cx.signal(false);
    let note = cx.signal(String::new());
    let update = move |w: &mut WriteCx<'_>| w.update(updated, |updated| *updated = !*updated);

    section("Popovers and searchable choices")
        .width(fraction(1.0))
        .on_command("choices.update", update)
        .on_command("choices.toggle", move |w| w.update(visible, |v| *v = !*v))
        .child(text("City").font_weight(500))
        .child(show(
            move |r| r.get(visible),
            move |b| {
                select(SelectSearch::new(b, options, SelectionModel::Single(selected.into())))
                    .test_id("city")
                    .label("City")
                    .options(options)
                    .virtualized(VirtualOptions { estimated_row_height: 44.0, ..Default::default() })
                    .trigger(city_trigger)
            },
        ))
        .child(
            text(move |r: &mut ReadCx<'_>| {
                let current = r.get(selected);
                let label = current.and_then(|id| r.with_row(options, &id, |item| item.map(|choice| choice.label.clone())));
                format!("Selected city: {}", label.as_deref().unwrap_or("None"))
            })
            .test_id("chosen-city")
            .font(Font::Subheadline),
        )
        .child(
            hstack()
                .spacing(spacing_steps(2.0))
                .wrap(FlexWrap::Wrap)
                .child(button("Update options").test_id("update-cities").on_tap(update))
                .child(button("Toggle city picker").test_id("toggle-city").on_tap(move |w| w.update(visible, |v| *v = !*v))),
        )
        .child(
            popover(PopoverState::controlled(details.into()))
                .test_id("details")
                .trigger(button("Open popover").build())
                .content(move |_| {
                    vstack()
                        .width(280.0)
                        .max_width(fraction(1.0))
                        .spacing(spacing_steps(3.0))
                        .child(text("Note").font_weight(500))
                        .child(text_field(note.into()).test_id("choice-note").label("Note").width(fraction(1.0)))
                        .child(button("Done").test_id("close-details").on_tap(move |w| w.set(details, false)))
                })
                .build(cx),
        )
        .child(button("Choose in a dialog").test_id("open-choices-dialog").on_tap(move |w| w.set(dialog, true)).build().overlay(
            Placement::BELOW,
            move |r| r.get(dialog),
            move |b| {
                vstack()
                    .test_id("choices-dialog")
                    .semantic_role(SemanticRole::Dialog)
                    .label("Choose a destination")
                    .width(320.0)
                    .padding(spacing_steps(4.0))
                    .spacing(spacing_steps(3.0))
                    .corner_radius(RadiusToken::Large)
                    .border(1)
                    .border_color(ColorToken::Border)
                    .background(ColorToken::Surface)
                    .shadow(Elevation::Floating)
                    .layer(LayerPolicy { dismiss_on_outside_press: false, ..LayerPolicy::modal() }, move |w| w.set(dialog, false))
                    .child(text("Choose a destination").font_weight(600))
                    .child(
                        select(SelectSearch::new(b, options, SelectionModel::Single(selected.into())))
                            .test_id("dialog-city")
                            .label("Destination")
                            .options(options)
                            .virtualized(VirtualOptions { estimated_row_height: 44.0, ..Default::default() })
                            .trigger(city_trigger),
                    )
                    .child(button("Done").test_id("close-choices-dialog").on_tap(move |w| w.set(dialog, false)))
            },
        ))
        .child(
            text(move |r: &mut ReadCx<'_>| if r.get(updated) { "Options updated" } else { "Original options" })
                .test_id("choices-revision")
                .font(Font::Subheadline),
        )
}

fn city_trigger(caption: ReadSignal<String>) -> El {
    button(caption).build().width(fraction(1.0)).min_width(0.0).text_overflow(TextOverflow::Ellipsis)
}
