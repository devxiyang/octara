//! Action emphasis, size and interactive states.

use super::{Controls, section};
use octara::prelude::*;
use octara_kit::{ButtonVariant, Choice, ControlSize, button, icon_button, icons, segmented, toggle_button};

const VARIANTS: [(&str, ButtonVariant); 4] = [
    ("Primary", ButtonVariant::Primary),
    ("Secondary", ButtonVariant::Secondary),
    ("Ghost", ButtonVariant::Ghost),
    ("Destructive", ButtonVariant::Destructive),
];
const SIZES: [(&str, ControlSize); 3] = [("Small", ControlSize::Small), ("Regular", ControlSize::Regular), ("Large", ControlSize::Large)];

pub(super) fn view(build: &mut BuildCx<'_>, controls: Controls) -> El {
    let favorite = build.signal(true);
    let ordering = build.signal(Some("recent"));
    let choices = build.list_from([("recent", Choice::new("Recent")), ("name", Choice::new("Name")), ("size", Choice::new("Size"))]);
    build.watch(
        move |read| read.get(ordering),
        move |write, order, previous| {
            if previous.is_some() {
                controls.report(
                    write,
                    match order {
                        Some("recent") => "Sorted by recency",
                        Some("name") => "Sorted by name",
                        _ => "Sorted by size",
                    },
                );
            }
        },
    );
    let matrix = section("Button variants and sizes").children(SIZES.map(|(label, size)| {
        hstack()
            .spacing(10.0)
            .align(Align::Center)
            .wrap(FlexWrap::Wrap)
            .child(text(label).width(72.0).font(Font::Caption).foreground(ColorToken::LabelSecondary))
            .children(VARIANTS.map(|(name, variant)| {
                button(name)
                    .variant(variant)
                    .control_size(size)
                    .test_id(format!("actions-{}-{}", name.to_lowercase(), label.to_lowercase()))
                    .disabled(controls.disabled)
                    .loading(controls.loading)
                    .on_tap(move |write| controls.report(write, name))
                    .build()
                    .style_with(move |read, style| if read.get(controls.pill) { style.shape(Shape::Capsule) } else { style })
            }))
    }));
    let size = controls.size;
    let states = section("Button states")
        .child(
            hstack()
                .align(Align::Center)
                .spacing(12.0)
                .wrap(FlexWrap::Wrap)
                .child(button("Loading").primary().loading(true_signal(build)))
                .child(button("Disabled").disabled(true))
                .child(button("Pill").pill().on_tap(move |write| controls.report(write, "Pill"))),
        )
        .child(keyed(
            move |read| size_key(read.get(size)),
            move |_, key| {
                let size = SIZES[*key].1;
                button("Try action")
                    .primary()
                    .control_size(size)
                    .leading(icon(icons::ARROW_RIGHT.into()).size(14.0))
                    .test_id("actions-try")
                    .disabled(controls.disabled)
                    .loading(controls.loading)
                    .on_tap(move |write| controls.report(write, "Action activated"))
            },
        ));
    let compact = section("Icon, toggle and segmented")
        .child(
            hstack()
                .align(Align::Center)
                .spacing(8.0)
                .child(
                    icon_button(icons::ARROW_CLOCKWISE)
                        .label("Refresh")
                        .tooltip("Refresh")
                        .on_tap(move |write| controls.report(write, "Refreshed")),
                )
                .child(toggle_button("Favorite").pressed(favorite.into()).leading(icon(icons::STAR.into())).test_id("actions-favorite")),
        )
        .child(segmented(ordering.into(), choices).id("actions-order").label("Sort order"));
    vstack()
        .spacing(14.0)
        .child(matrix)
        .child(hstack().spacing(14.0).wrap(FlexWrap::Wrap).child(states.grow(1.0).basis(320.0)).child(compact.grow(1.0).basis(310.0)))
}

fn true_signal(build: &mut BuildCx<'_>) -> Signal<bool> {
    build.signal(true)
}

fn size_key(size: ControlSize) -> usize {
    match size {
        ControlSize::Small => 0,
        ControlSize::Regular => 1,
        ControlSize::Large => 2,
    }
}
